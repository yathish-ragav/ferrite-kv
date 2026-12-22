use super::Durability::*;
use super::OpenMode::*;
use super::*;
use crate::persistence::{Effect, PROLOGUE_BYTES, ReplayFailure, encode_record};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    fs::{self, DirBuilder, OpenOptions},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
};

thread_local! {
    pub(in crate::persistence) static NOW:Cell<Option<Instant>>=const {Cell::new(None)};
    static PAUSE_AT:Cell<Stage>=const {Cell::new(Stage::Append)};
    static HOOK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    static FAIL:Cell<Option<Stage>>=const {Cell::new(None)};
    static EVENTS:RefCell<Vec<Stage>>=const {RefCell::new(Vec::new())};
    static WRITES:RefCell<VecDeque<Action>>=const {RefCell::new(VecDeque::new())};
}

pub(super) fn checkpoint(stage: Stage) -> Result<()> {
    EVENTS.with_borrow_mut(|v| v.push(stage));
    crash::checkpoint(stage);
    if stage == PAUSE_AT.get()
        && let Some(hook) = HOOK.take()
    {
        hook();
    }
    if FAIL.get() == Some(stage) {
        FAIL.set(None);
        return Err(Error::Io(io::ErrorKind::Other));
    }
    Ok(())
}

enum Action {
    Short(usize),
    Pause,
    Fail(i32),
    Lost,
}
pub(super) struct Scripted<'a>(pub(super) &'a mut File);
impl Write for Scripted<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match WRITES.with_borrow_mut(VecDeque::pop_front) {
            Some(Action::Pause) => crash::pause(),
            Some(Action::Fail(code)) => Err(io::Error::from_raw_os_error(code)),
            Some(Action::Short(n)) => self.0.write(&buf[..n.min(buf.len())]),
            Some(Action::Lost) => {
                self.0.write_all(buf)?;
                Err(io::Error::other("unknown progress"))
            }
            None => self.0.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub(in crate::persistence) fn before_append(hook: impl FnOnce() + 'static) {
    PAUSE_AT.set(Stage::Append);
    HOOK.set(Some(Box::new(hook)));
}

pub(in crate::persistence) fn before_apply(hook: impl FnOnce() + 'static) {
    PAUSE_AT.set(Stage::Apply);
    HOOK.set(Some(Box::new(hook)));
}

pub(in crate::persistence) fn after_apply(hook: impl FnOnce() + 'static) {
    PAUSE_AT.set(Stage::Applied);
    HOOK.set(Some(Box::new(hook)));
}

pub(in crate::persistence) fn fail_partial_apply_after(hook: impl FnOnce() + 'static) {
    PAUSE_AT.set(Stage::PartialApply);
    HOOK.set(Some(Box::new(move || {
        hook();
        FAIL.set(Some(Stage::PartialApply));
    })));
}

pub(in crate::persistence) fn before_sync(hook: impl FnOnce() + 'static) {
    PAUSE_AT.set(Stage::AofSync);
    HOOK.set(Some(Box::new(hook)));
}

pub(in crate::persistence) fn fail_next_sync() {
    FAIL.set(Some(Stage::AofSync));
}

#[derive(Clone)]
pub(in crate::persistence) struct Temp(pub(in crate::persistence) PathBuf, Arc<Fixture>);

struct Fixture {
    path: PathBuf,
    preserve: AtomicBool,
}

impl Temp {
    pub(in crate::persistence) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::var_os("FERRITE_TEST_EXT4_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        assert!(root.is_absolute(), "persistence test root must be absolute");
        let root_dir = File::open(&root).expect("open persistence test root");
        files::filesystem(&root_dir).expect("persistence tests require supported ext4");
        let path = root.join(format!(
            "ferrite-owner-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, SeqCst)
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(
            path.clone(),
            Arc::new(Fixture {
                path,
                preserve: AtomicBool::new(false),
            }),
        )
    }
    pub(in crate::persistence) fn preserve(&self) {
        self.1.preserve.store(true, SeqCst);
    }
    pub(in crate::persistence) fn open(
        &self,
        mode: OpenMode,
        policy: Durability,
    ) -> Result<FileOwner> {
        FileOwner::open(
            &self.0,
            mode,
            policy,
            StorageLimits::default(),
            ShardCount::default(),
        )
    }
    fn timed(&self, mode: OpenMode, policy: Durability, clock: &Arc<Manual>) -> Result<FileOwner> {
        FileOwner::open_with_clock(
            &self.0,
            mode,
            policy,
            StorageLimits {
                max_entries: 2,
                max_payload_bytes: 8,
            },
            ShardCount::new(1).unwrap(),
            clock.clone(),
        )
    }
    pub(in crate::persistence) fn metadata(&self) -> Metadata {
        Metadata::decode(&fs::read(self.0.join(files::META)).unwrap()).unwrap()
    }
    fn log(&self) -> Vec<u8> {
        fs::read(self.0.join(files::AOF)).unwrap()
    }
    fn append(&self, bytes: &[u8]) {
        OpenOptions::new()
            .append(true)
            .open(self.0.join(files::AOF))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.preserve.load(SeqCst) {
            eprintln!("preserved fixture {}", self.path.display());
            return;
        }
        if let Err(error) = fs::remove_dir_all(&self.path) {
            eprintln!("fixture cleanup failed {}: {error}", self.path.display());
            assert!(std::thread::panicking(), "fixture cleanup failed: {error}");
        }
    }
}

#[derive(Default)]
pub(in crate::persistence) struct Manual(AtomicU64);
impl Manual {
    pub(in crate::persistence) fn set(&self, time: u64) {
        self.0.store(time, SeqCst);
    }
}
impl Clock for Arc<Manual> {
    fn unix_ms(&self) -> Option<u64> {
        Some(self.0.load(SeqCst))
    }
}

#[test]
fn initialize_lock_modes_checked_close_and_repeated_reopen() {
    let tmp = Temp::new();
    assert!(tmp.open(Reopen, Always).is_err());
    let mut db = tmp.open(Initialize, Always).unwrap();
    assert!(matches!(tmp.open(Reopen, Never), Err(Error::Busy)));
    for name in ["owner.lock", files::AOF, files::META] {
        let m = fs::metadata(tmp.0.join(name)).unwrap();
        assert_eq!(m.mode() & 0o7777, 0o600);
        assert_eq!(m.nlink(), 1);
    }
    let id = tmp.metadata().database_id;
    db.set(b"\0\xff", b"\r\n").unwrap();
    let (end, meta) = db.status().unwrap();
    assert_eq!(meta.synchronized_sequence, 1);
    assert_eq!(meta.synchronized_end, end.end_offset);
    assert_eq!(meta.synchronized_crc, end.checksum);
    db.close().unwrap();
    assert!(tmp.open(Initialize, Always).is_err());
    for policy in [Never, Everysec, Always] {
        let mut db = tmp.open(Reopen, policy).unwrap();
        assert_eq!(db.get(b"\0\xff").unwrap().unwrap(), b"\r\n".as_slice());
        assert_eq!(db.status().unwrap().0, end);
        assert_eq!(tmp.metadata().database_id, id);
        db.close().unwrap();
    }
}

#[test]
fn append_short_counts_interruption_zero_disk_errors_and_lost_completion() {
    use nix::libc::{EDQUOT, EINTR, EIO, ENOSPC};
    let tmp = Temp::new();
    let mut db = tmp.open(Initialize, Always).unwrap();
    WRITES.with_borrow_mut(|w| w.extend([Action::Short(3), Action::Fail(EINTR), Action::Short(4)]));
    db.set(b"a", b"b").unwrap();
    db.close().unwrap();
    let mut db = tmp.open(Reopen, Always).unwrap();
    assert_eq!(db.get(b"a").unwrap().unwrap(), b"b".as_slice());
    db.close().unwrap();

    for action in [
        Action::Short(0),
        Action::Fail(EIO),
        Action::Fail(ENOSPC),
        Action::Fail(EDQUOT),
        Action::Lost,
    ] {
        let tmp = Temp::new();
        let mut db = tmp.open(Initialize, Never).unwrap();
        let survived = matches!(action, Action::Lost);
        WRITES.with_borrow_mut(|w| w.push_back(action));
        assert!(matches!(db.set(b"x", b"y"), Err(Error::Io(_))));
        assert_eq!(db.store.totals().0, 0);
        assert_eq!(db.set(b"x", b"new"), Err(Error::Stopped));
        assert_eq!(db.get(b"x"), Err(Error::Stopped));
        assert_eq!(db.close(), Err(Error::Stopped));
        let mut db = tmp.open(Reopen, Never).unwrap();
        assert_eq!(db.get(b"x").unwrap().is_some(), survived);
        db.close().unwrap();
    }
    let tmp = Temp::new();
    let mut db = tmp.open(Initialize, Always).unwrap();
    WRITES.with_borrow_mut(|w| w.extend([Action::Short(10), Action::Fail(EIO)]));
    assert!(db.set(b"x", b"y").is_err());
    drop(db);
    let before = tmp.log();
    assert_eq!(before.len(), PROLOGUE_BYTES + 10);
    assert!(matches!(
        tmp.open(Reopen, Never),
        Err(Error::Replay(ReplayError {
            kind: ReplayFailure::IncompleteTail,
            ..
        }))
    ));
    assert_eq!(tmp.log(), before);
}

#[test]
fn exact_apply_and_publication_order_and_fatal_boundaries() {
    use Stage::*;
    let stages = [
        Encode,
        Append,
        Apply,
        Applied,
        AofSync,
        MetadataWrite,
        MetadataSync,
        Replace,
        DirectorySync,
        Release,
    ];
    for (index, fail) in stages.iter().copied().enumerate() {
        let tmp = Temp::new();
        let mut db = tmp.open(Initialize, Always).unwrap();
        let prior = tmp.metadata();
        EVENTS.with_borrow_mut(Vec::clear);
        FAIL.set(Some(fail));
        assert!(db.set(b"k", b"v").is_err());
        EVENTS.with_borrow(|v| assert_eq!(v, &stages[..=index]));
        assert_eq!(db.journal.accepted.sequence, u64::from(index >= 2));
        assert_eq!(db.store.totals().0, usize::from(index >= 3));
        assert_eq!(
            db.journal.installed.synchronized_sequence,
            u64::from(index >= 9)
        );
        if index < 8 {
            assert_eq!(tmp.metadata(), prior);
        }
        assert_eq!(db.dbsize(), Err(Error::Stopped));
        drop(db);
        let mut db = tmp.open(Reopen, Never).unwrap();
        assert_eq!(db.dbsize().unwrap(), usize::from(index >= 2));
        assert_eq!(tmp.metadata().synchronized_sequence, u64::from(index >= 2));
        assert!(!tmp.0.join("data.meta.tmp").exists());
        db.close().unwrap();
    }
}

#[test]
fn policies_schedule_first_dirty_deadline_and_drain_exactly() {
    let tmp = Temp::new();
    let mut db = tmp.open(Initialize, Everysec).unwrap();
    let start = Instant::now();
    NOW.set(Some(start));
    db.set(b"a", b"1").unwrap();
    let at = start + Duration::from_secs(1);
    assert_eq!(db.sync_deadline(), Ok(Some(at)));
    NOW.set(Some(at - Duration::from_nanos(1)));
    db.set(b"b", b"2").unwrap();
    assert_eq!(db.sync_deadline(), Ok(Some(at)));
    db.sync_if_due().unwrap();
    assert_eq!(tmp.metadata().synchronized_sequence, 0);
    NOW.set(Some(at));
    db.set(b"c", b"3").unwrap();
    assert_eq!(tmp.metadata().synchronized_sequence, 2);
    assert_eq!(db.sync_deadline(), Ok(Some(at + Duration::from_secs(1))));
    NOW.set(Some(at + Duration::from_secs(99)));
    db.sync_if_due().unwrap();
    assert_eq!(tmp.metadata().synchronized_sequence, 3);
    assert_eq!(db.sync_deadline(), Ok(None));
    db.set(b"d", b"4").unwrap();
    db.close().unwrap();
    assert_eq!(tmp.metadata().synchronized_sequence, 4);
    let mut db = tmp.open(Reopen, Never).unwrap();
    db.set(b"e", b"5").unwrap();
    assert_eq!(db.sync_deadline(), Ok(None));
    FAIL.set(Some(Stage::AofSync));
    db.sync_if_due().unwrap();
    db.close().unwrap();
    FAIL.set(None);
    assert_eq!(tmp.metadata().synchronized_sequence, 4);
    let mut db = tmp.open(Reopen, Everysec).unwrap();
    assert_eq!(tmp.metadata().synchronized_sequence, 5);
    db.set(b"f", b"6").unwrap();
    NOW.set(db.sync_deadline().unwrap());
    FAIL.set(Some(Stage::AofSync));
    assert!(db.get(b"f").is_err());
    assert_eq!(db.set(b"g", b"7"), Err(Error::Stopped));
    assert_eq!(tmp.metadata().synchronized_sequence, 5);
    NOW.set(None);
}

#[test]
fn durable_floor_covers_observations_errors_cleanup_and_unlogged_reclamation() {
    let clock = Arc::new(Manual::default());
    let tmp = Temp::new();
    clock.set(1000);
    let mut db = tmp.timed(Initialize, Never, &clock).unwrap();
    let base = tmp.metadata();
    db.set(b"a", b"1").unwrap();
    db.expire(b"a", 2).unwrap();
    clock.set(3000);
    assert_eq!(db.ttl(b"a"), Ok(Ttl::RemainingMillis(0)));
    db.expire(b"a", 2).unwrap();
    assert_eq!(
        tmp.metadata(),
        Metadata {
            floor: 3000,
            ..base
        }
    );
    drop(db);
    clock.set(4000);
    let mut db = tmp.timed(Reopen, Never, &clock).unwrap();
    assert_eq!(db.ttl(b"a"), Ok(Ttl::RemainingMillis(1000)));
    let base = tmp.metadata();
    assert_eq!(base.synchronized_sequence, 3);
    db.set(b"b", b"2").unwrap();
    assert_eq!(db.exists(&[b"a", b"b", b"a"]), Ok(3));
    clock.set(5001);
    assert_eq!(db.get(b"a"), Ok(None));
    assert_eq!(
        tmp.metadata(),
        Metadata {
            floor: 5001,
            ..base
        }
    );
    assert_eq!(
        db.set(b"c", b"3"),
        Err(Error::Rejected(Rejection::Storage(
            StorageError::EntryLimitExceeded
        )))
    );
    let before = tmp.log();
    clock.set(5100);
    assert_eq!(
        db.expire(b"z", i64::MAX / 1000),
        Err(Error::Rejected(Rejection::Expire(ExpireError::OutOfRange)))
    );
    assert_eq!(
        tmp.metadata(),
        Metadata {
            floor: 5100,
            ..base
        }
    );
    clock.set(5200);
    assert_eq!(db.expire(b"missing", 1), Ok(false));
    assert_eq!(
        tmp.metadata(),
        Metadata {
            floor: 5200,
            ..base
        }
    );
    clock.set(5300);
    assert_eq!(db.maintain(), Ok(1));
    assert_eq!(
        tmp.metadata(),
        Metadata {
            floor: 5300,
            ..base
        }
    );
    assert_eq!(tmp.log(), before);
    db.set(b"c", b"3").unwrap();
    db.close().unwrap();
    clock.set(1);
    let mut db = tmp.timed(Reopen, Always, &clock).unwrap();
    assert_eq!(db.dbsize(), Ok(2));
    assert_eq!(db.get(b"a"), Ok(None));
    assert_eq!(db.del(&[b"c", b"b", b"c"]), Ok(2));
    assert_eq!(db.status().unwrap().0.time, 5300);
    db.close().unwrap();
    let mut db = tmp.timed(Reopen, Never, &clock).unwrap();
    assert_eq!(db.dbsize(), Ok(0));
    db.close().unwrap();
}

#[test]
fn read_only_miss_survives_rollback_and_failed_floor_prevents_dependent_append() {
    for stage in [
        Stage::MetadataWrite,
        Stage::MetadataSync,
        Stage::Replace,
        Stage::DirectorySync,
    ] {
        let tmp = Temp::new();
        let clock = Arc::new(Manual::default());
        let mut db = tmp.timed(Initialize, Never, &clock).unwrap();
        db.set(b"a", b"v").unwrap();
        db.expire(b"a", 1).unwrap();
        let before = tmp.log();
        clock.set(500);
        FAIL.set(Some(stage));
        assert!(db.expire(b"a", 2).is_err());
        assert_eq!(tmp.log(), before);
        assert_eq!(db.get(b"a"), Err(Error::Stopped));
        drop(db);
        clock.set(501);
        let mut db = tmp.timed(Reopen, Never, &clock).unwrap();
        assert_eq!(db.ttl(b"a"), Ok(Ttl::RemainingMillis(499)));
        clock.set(1001);
        assert_eq!(db.get(b"a"), Ok(None));
        drop(db);
        clock.set(0);
        let mut db = tmp.timed(Reopen, Never, &clock).unwrap();
        assert_eq!(db.get(b"a"), Ok(None));
        assert_eq!(tmp.metadata().floor, 1001);
        db.close().unwrap();
    }
}

#[test]
fn initialization_and_recovery_fail_closed_at_each_boundary() {
    use Stage::*;
    for stage in [
        PrologueWrite,
        PrologueSync,
        PrologueDirectory,
        MetadataWrite,
        MetadataSync,
        Replace,
        DirectorySync,
        Replay,
        AofSync,
    ] {
        let tmp = Temp::new();
        FAIL.set(Some(stage));
        assert!(tmp.open(Initialize, Never).is_err());
        let log = tmp.log();
        assert!(tmp.open(Initialize, Always).is_err());
        assert_eq!(log, tmp.log());
        let reopened = tmp.open(Reopen, Never);
        if matches!(stage, DirectorySync | Replay | AofSync) {
            reopened.unwrap().close().unwrap();
        } else {
            assert!(reopened.is_err());
        }
    }
    for stage in [
        Replay,
        AofSync,
        MetadataWrite,
        MetadataSync,
        Replace,
        DirectorySync,
        Close,
    ] {
        let tmp = Temp::new();
        let mut db = tmp.open(Initialize, Never).unwrap();
        db.set(b"k", b"v").unwrap();
        db.close().unwrap();
        let log = tmp.log();
        FAIL.set(Some(stage));
        assert!(tmp.open(Reopen, Never).and_then(FileOwner::close).is_err());
        assert_eq!(tmp.log(), log);
        let mut db = tmp.open(Reopen, Never).unwrap();
        assert_eq!(db.get(b"k").unwrap().unwrap(), b"v".as_slice());
        db.close().unwrap();
    }
}

#[test]
fn path_checks_reject_links_special_files_wrong_modes_and_unsafe_ancestors() {
    let tmp = Temp::new();
    let init = |path: &Path| {
        FileOwner::open(
            path,
            Initialize,
            Never,
            StorageLimits::default(),
            ShardCount::default(),
        )
    };
    assert!(init(Path::new("relative")).is_err());
    assert!(init(&tmp.0.join("../bad")).is_err());
    let child = tmp.0.join("child");
    DirBuilder::new().mode(0o700).create(&child).unwrap();
    symlink(&child, tmp.0.join("link")).unwrap();
    assert!(init(&tmp.0.join("link")).is_err());
    fs::set_permissions(&tmp.0, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(init(&child).is_err());
    assert!(init(&tmp.0).is_err());
    fs::set_permissions(&tmp.0, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(init(&tmp.0).is_err());
    for name in ["owner.lock", files::AOF, files::META, "data.meta.tmp"] {
        let tmp = Temp::new();
        tmp.open(Initialize, Always).unwrap().close().unwrap();
        let path = tmp.0.join(name);
        if !path.exists() {
            fs::write(&path, b"stale").unwrap();
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(tmp.open(Reopen, Never).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let link = tmp.0.join("linked");
        fs::hard_link(&path, &link).unwrap();
        assert!(tmp.open(Reopen, Never).is_err());
        fs::remove_file(&path).unwrap();
        symlink(&link, &path).unwrap();
        assert!(tmp.open(Reopen, Never).is_err());
        fs::remove_file(&path).unwrap();
        nix::unistd::mkfifo(
            &path,
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();
        assert!(tmp.open(Reopen, Never).is_err());
    }
    assert_eq!(
        files::filesystem(&File::open("/dev/shm").unwrap()),
        Err(Error::UnsupportedFilesystem)
    );
}

#[test]
fn independent_process_cannot_enter_locked_database() {
    const CHILD: &str = "FERRITE_TEST_LOCK_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        assert!(matches!(
            FileOwner::open(
                Path::new(&path),
                Reopen,
                Never,
                StorageLimits::default(),
                ShardCount::default()
            ),
            Err(Error::Busy)
        ));
        return;
    }
    let tmp = Temp::new();
    let db = tmp.open(Initialize, Always).unwrap();
    let mut child = process::Process::launch(&tmp, "independent-lock", |command| {
        command.env(CHILD, &tmp.0);
    });
    assert!(
        child
            .finish_until(false, Instant::now() + Duration::from_secs(10))
            .unwrap()
            .success()
    );
    db.close().unwrap();
}

#[test]
fn changed_extent_missing_pair_and_corruption_never_auto_repair() {
    let tmp = Temp::new();
    let mut db = tmp.open(Initialize, Always).unwrap();
    db.set(b"k", b"value").unwrap();
    tmp.append(b"X");
    assert_eq!(db.set(b"z", b"v"), Err(Error::Extent));
    assert_eq!(db.get(b"k"), Err(Error::Stopped));
    drop(db);
    let before = tmp.log();
    assert!(tmp.open(Reopen, Always).is_err());
    assert_eq!(before, tmp.log());
    let mut corrupt = before[..before.len() - 1].to_vec();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(tmp.0.join(files::AOF), &corrupt).unwrap();
    assert!(tmp.open(Reopen, Always).is_err());
    assert_eq!(tmp.log(), corrupt);
    corrupt.pop();
    fs::write(tmp.0.join(files::AOF), &corrupt).unwrap();
    assert!(tmp.open(Reopen, Always).is_err());
    let other = Temp::new();
    other.open(Initialize, Never).unwrap().close().unwrap();
    fs::copy(other.0.join(files::META), tmp.0.join(files::META)).unwrap();
    assert!(matches!(
        tmp.open(Reopen, Never),
        Err(Error::Replay(ReplayError {
            kind: ReplayFailure::Codec(CodecError::Identity),
            ..
        }))
    ));
    fs::rename(tmp.0.join(files::META), tmp.0.join("data.meta.tmp")).unwrap();
    assert!(tmp.open(Reopen, Never).is_err());
    assert!(tmp.0.join("data.meta.tmp").exists());
}
mod crash;
pub(in crate::persistence) mod process;

pub(crate) fn crash_response_checkpoint() -> Option<bool> {
    crash::response_checkpoint()
}

pub(crate) fn crash_pause_response() -> ! {
    crash::pause()
}

pub(crate) fn crash_listener_ready(address: std::net::SocketAddr) {
    crash::listener_ready(address);
}
pub(in crate::persistence) mod m7d;
pub(in crate::persistence) mod memory;
mod ownership;
mod repair;

#[test]
fn unwind_mid_application_cannot_expose_partial_state_or_skip_replay() {
    let tmp = Temp::new();
    let mut db = tmp.open(Initialize, Always).unwrap();
    db.set(b"a", b"v").unwrap();
    db.set(b"b", b"w").unwrap();
    crate::storage::exclusive::INTERRUPT_APPLICATION.set(true);
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| db.del(&[b"a", b"b"])));
    assert!(crashed.is_err());
    assert_eq!(db.status(), Err(Error::Stopped));
    assert_eq!(db.dbsize(), Err(Error::Stopped));
    assert_eq!(db.set(b"a", b"new"), Err(Error::Stopped));
    assert_eq!(tmp.metadata().synchronized_sequence, 2);
    drop(db);
    let mut db = tmp.open(Reopen, Never).unwrap();
    assert_eq!(db.dbsize(), Ok(0));
    assert_eq!(tmp.metadata().synchronized_sequence, 3);
    db.close().unwrap();
}

#[test]
fn idle_deadline_and_failed_shutdown_barrier() {
    let tmp = Temp::new();
    NOW.set(Some(Instant::now()));
    let mut db = tmp.open(Initialize, Everysec).unwrap();
    db.set(b"a", b"1").unwrap();
    let deadline = db.sync_deadline().unwrap();
    db.wait_for_sync().unwrap();
    assert_eq!(NOW.get(), deadline);
    assert_eq!(tmp.metadata().synchronized_sequence, 1);
    db.set(b"b", b"2").unwrap();
    FAIL.set(Some(Stage::AofSync));
    assert!(db.close().is_err());
    assert_eq!(tmp.metadata().synchronized_sequence, 1);
    let mut db = tmp.open(Reopen, Always).unwrap();
    assert_eq!(db.dbsize(), Ok(2));
    assert_eq!(tmp.metadata().synchronized_sequence, 2);
    db.close().unwrap();
    NOW.set(None);
}

#[test]
fn replaced_lock_and_new_hardlink_stop_live_owner() {
    for name in ["owner.lock", files::AOF, files::META] {
        let tmp = Temp::new();
        let mut db = tmp.open(Initialize, Never).unwrap();
        if name == "owner.lock" {
            fs::rename(tmp.0.join(name), tmp.0.join("moved")).unwrap();
        } else {
            fs::hard_link(tmp.0.join(name), tmp.0.join("linked")).unwrap();
        }
        assert!(db.set(b"key", b"value").is_err());
        assert_eq!(db.dbsize(), Err(Error::Stopped));
        assert_eq!(tmp.log().len(), PROLOGUE_BYTES);
    }
}

#[test]
fn read_batch_limits_include_the_full_opcode_and_failure_never_releases_a_miss() {
    let tmp = Temp::new();
    let clock = Arc::new(Manual::default());
    let mut db = tmp.timed(Initialize, Never, &clock).unwrap();
    let bulk = vec![1; MAX_BULK];
    // Array header + EXISTS bulk + two seven-digit bulk headers and CRLF.
    let shorter = &bulk[..MAX_BULK - 40];
    assert_eq!(db.exists(&[&bulk, shorter]), Ok(0));
    assert_eq!(
        db.exists(&[&bulk, &bulk[..MAX_BULK - 39]]),
        Err(Error::Rejected(Rejection::Arguments))
    );
    db.set(b"k", b"v").unwrap();
    db.expire(b"k", 1).unwrap();
    clock.set(1001);
    FAIL.set(Some(Stage::MetadataSync));
    assert!(matches!(db.get(b"k"), Err(Error::Io(_))));
    assert_eq!(db.ttl(b"k"), Err(Error::Stopped));
    assert_eq!(tmp.metadata().floor, 0);
}

#[test]
fn persistent_maintenance_rotates_with_bounded_work_and_no_delete_records() {
    let tmp = Temp::new();
    let clock = Arc::new(Manual::default());
    let mut db = FileOwner::open_with_clock(
        &tmp.0,
        Initialize,
        Never,
        StorageLimits::default(),
        ShardCount::new(16).unwrap(),
        clock.clone(),
    )
    .unwrap();
    for key in 0..64u8 {
        db.set(&[key], b"value").unwrap();
        db.expire(&[key], 1).unwrap();
    }
    let end = db.status().unwrap().0;
    clock.set(1001);
    let mut total = 0;
    // Even if all 64 keys share a shard, sixteen visits suffice.
    for cycle in 0..32 {
        let removed = db.maintain().unwrap();
        assert!(removed <= 8 * 4);
        assert_eq!(db.cursor, if cycle % 2 == 0 { 8 } else { 0 });
        total += removed;
    }
    assert_eq!(total, 64);
    assert_eq!(db.status().unwrap().0, end);
    assert_eq!(tmp.metadata().floor, 1001);
    db.close().unwrap();
}

mod reliability;

// R17 uses the existing independent exclusive-state oracle after checked reopen.
pub(in crate::persistence) fn integrated_snapshot(
    owner: &mut FileOwner,
) -> crate::storage::exclusive::tests::Residents {
    crate::storage::exclusive::tests::snapshot(&mut owner.store)
}

type CloseState = (
    crate::storage::exclusive::tests::Residents,
    Option<(u64, usize)>,
);
thread_local! {
    static INTEGRATED_CLOSE: RefCell<Option<tokio::sync::oneshot::Sender<CloseState>>> = const { RefCell::new(None) };
}

pub(in crate::persistence) fn integrated_script(
    owner: &mut FileOwner,
    closed: tokio::sync::oneshot::Sender<CloseState>,
) {
    crate::storage::exclusive::tests::integrated_script(&mut owner.store);
    assert!(INTEGRATED_CLOSE.replace(Some(closed)).is_none());
}

pub(super) fn integrated_close(owner: &mut FileOwner) {
    if let Some(closed) = INTEGRATED_CLOSE.take() {
        let residents = integrated_snapshot(owner);
        let sampler = crate::storage::exclusive::tests::integrated_sampler(&mut owner.store);
        closed.send((residents, sampler)).unwrap();
    }
}
