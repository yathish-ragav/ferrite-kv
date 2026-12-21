//! All database names are fixed single components relative to pinned directories.
use std::{
    fs::{File, TryLockError},
    io::{BufRead, BufReader, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt},
    },
    path::{Component, Path},
    process,
};

use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, RenameFlags, open, openat, renameat2},
    sys::{
        stat::{Mode, SFlag, fstatat},
        statfs::{EXT4_SUPER_MAGIC, fstatfs},
    },
    unistd::{UnlinkatFlags, close, geteuid, unlinkat},
};

use super::{Error, Result, Stage, point, write_all};
#[cfg(test)]
use super::{StartupStage, readiness};
use crate::persistence::{Format, METADATA_BYTES, Metadata, Prologue};

pub(super) const AOF: &str = "data.aof";
pub(super) const META: &str = "data.meta";
const TEMP: &str = "data.meta.tmp";
const LOCK: &str = "owner.lock";

fn private_dir(dir: &File) -> Result<()> {
    let stat = dir.metadata()?;
    if stat.uid() != geteuid().as_raw() || stat.mode() & 0o7777 != 0o700 {
        return Err(Error::UnsafePath);
    }
    Ok(())
}

fn mount_id(file: &File) -> Result<String> {
    let file = File::open(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    for line in BufReader::new(file).lines() {
        let line = line?;
        if let Some(id) = line.strip_prefix("mnt_id:") {
            return Ok(id.trim().to_owned());
        }
    }
    Err(Error::UnsupportedFilesystem)
}

// ext2/3 share the magic. Check the actual mount type and reject mounts
// explicitly disabling barriers. Missing mount information fails closed.
pub(super) fn filesystem(dir: &File) -> Result<()> {
    if fstatfs(dir)?.filesystem_type() != EXT4_SUPER_MAGIC {
        return Err(Error::UnsupportedFilesystem);
    }
    let id = mount_id(dir)?;
    for line in BufReader::new(File::open("/proc/self/mountinfo")?).lines() {
        let line = line?;
        if line.split_whitespace().next() != Some(id.as_str()) {
            continue;
        }
        if let Some((_, info)) = line.split_once(" - ext4 ")
            && let Some(options) = info.split_whitespace().nth(1)
            && !options
                .split(',')
                .any(|o| matches!(o, "nobarrier" | "barrier=0" | "noload" | "norecovery"))
        {
            return Ok(());
        }
        break;
    }
    Err(Error::UnsupportedFilesystem)
}

fn directory(path: &Path) -> Result<File> {
    let mut parts = path.components().peekable();
    if parts.next() != Some(Component::RootDir) || parts.peek().is_none() {
        return Err(Error::UnsafePath);
    }
    let flags = OFlag::O_DIRECTORY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW;
    let mut parent = File::from(open("/", flags, Mode::empty())?);
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(Error::UnsafePath);
        };
        let stat = parent.metadata()?;
        // A root-owned sticky ancestor (e.g. /tmp) protects names owned by
        // the service or root. Every next component must itself be trusted.
        if (stat.uid() != 0 && stat.uid() != geteuid().as_raw())
            || (stat.mode() & 0o022 != 0 && !(stat.uid() == 0 && stat.mode() & 0o1000 != 0))
        {
            return Err(Error::UnsafePath);
        }
        let child = File::from(openat(&parent, name, flags, Mode::empty())?);
        #[cfg(test)]
        assert_ne!(
            nix::fcntl::fcntl(&child, nix::fcntl::FcntlArg::F_GETFD).unwrap()
                & nix::libc::FD_CLOEXEC,
            0
        );
        if parts.peek().is_none() {
            private_dir(&child)?;
            filesystem(&child)?;
            #[cfg(test)]
            readiness::start(StartupStage::ParentDirectorySync);
            parent.sync_all()?;
            #[cfg(test)]
            readiness::end(StartupStage::ParentDirectorySync);
        }
        parent = child;
    }
    Ok(parent)
}

fn inspect(dir: &File, name: &str) -> Result<Option<u64>> {
    let stat = match fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Err(Errno::ENOENT) => return Ok(None),
        other => other?,
    };
    if SFlag::from_bits_truncate(stat.st_mode) != SFlag::S_IFREG
        || stat.st_uid != geteuid().as_raw()
        || stat.st_mode & 0o7777 != 0o600
        || stat.st_nlink != 1
        || stat.st_dev != dir.metadata()?.dev()
    {
        return Err(Error::UnsafePath);
    }
    Ok(Some(stat.st_ino))
}

fn verify(dir: &File, name: &str, file: &File) -> Result<()> {
    let stat = file.metadata()?;
    if !stat.is_file()
        || stat.uid() != geteuid().as_raw()
        || stat.mode() & 0o7777 != 0o600
        || stat.nlink() != 1
        || stat.dev() != dir.metadata()?.dev()
        || inspect(dir, name)? != Some(stat.ino())
    {
        return Err(Error::UnsafePath);
    }
    Ok(())
}

fn regular(dir: &File, name: &str, flags: OFlag, create: bool) -> Result<File> {
    let before = inspect(dir, name)?;
    if create == before.is_some() {
        return Err(Error::UnexpectedFiles);
    }
    let mut flags =
        flags | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_NOCTTY;
    if create {
        flags |= OFlag::O_CREAT | OFlag::O_EXCL;
    }
    let file = File::from(openat(dir, name, flags, Mode::S_IRUSR | Mode::S_IWUSR)?);
    #[cfg(test)]
    assert_ne!(
        nix::fcntl::fcntl(&file, nix::fcntl::FcntlArg::F_GETFD).unwrap() & nix::libc::FD_CLOEXEC,
        0
    );
    verify(dir, name, &file)?;
    if mount_id(dir)? != mount_id(&file)?
        || before.is_some_and(|ino| file.metadata().map_or(true, |m| m.ino() != ino))
    {
        return Err(Error::UnsafePath);
    }
    Ok(file)
}

// flock belongs to the open file description, which can briefly survive
// close in a child spawned by another thread. Only the acquiring process
// may explicitly unlock it, and only after all dependent descriptors close.
struct Ownership {
    file: Option<File>,
    pid: u32,
}

impl Ownership {
    fn acquire(file: File) -> Result<Self> {
        let acquired = file.try_lock();
        #[cfg(test)]
        {
            tests::trace_lock(&file, &format!("acquire {acquired:?}"));
            if matches!(acquired, Err(TryLockError::WouldBlock))
                && (std::thread::current().name().is_some_and(|name| {
                    name.ends_with("composite_is_one_record_and_recovers_under_both_policies")
                }) || std::env::var_os("FERRITE_TEST_CRASH_POINT").is_some())
            {
                tests::snapshot_lock(&file);
            }
        }
        acquired.map_err(|e| match e {
            TryLockError::WouldBlock => Error::Busy,
            TryLockError::Error(e) => Error::from(e),
        })?;
        Ok(Self {
            file: Some(file),
            pid: process::id(),
        })
    }

    fn file(&self) -> &File {
        self.file.as_ref().expect("ownership descriptor")
    }

    fn check_process(&self) -> Result<()> {
        if self.pid != process::id() {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    fn close(mut self) -> Result<()> {
        self.check_process()?;
        let file = self.file.take().expect("ownership descriptor");
        // On unlock failure, close the descriptor and report the error.
        // A surviving inherited descriptor may retain the lock.
        let unlocked = file.unlock();
        #[cfg(test)]
        tests::trace_lock(&file, &format!("checked unlock {unlocked:?}"));
        unlocked?;
        close(file)?;
        Ok(())
    }
}

impl Drop for Ownership {
    fn drop(&mut self) {
        if self.pid == process::id()
            && let Some(file) = &self.file
        {
            // Drop cannot report unlock errors. Closing the descriptor still
            // allows the kernel to release the lock when its last reference
            // disappears. Never unlock from an inheriting process.
            let _unlocked = file.unlock();
            #[cfg(test)]
            tests::trace_lock(file, &format!("drop unlock {_unlocked:?}"));
        }
    }
}

// Keep the ownership guard last, including on early return and unwind.
pub(super) struct Directory {
    pub(super) progress: Option<super::Progress>,
    pub(super) format: Format,
    dir: File,
    lock: Ownership,
}

impl Directory {
    #[cfg(test)]
    pub(super) fn clone_lock(&self) -> File {
        let clone = self.lock.file().try_clone().unwrap();
        tests::trace_lock(&clone, "clone");
        clone
    }

    pub(super) fn progress(&self) -> bool {
        self.progress.as_ref().is_some_and(|report| report())
    }

    pub(super) fn acquire(path: &Path, initialize: bool, format: Format) -> Result<Self> {
        #[cfg(test)]
        readiness::start(StartupStage::DirectoryTraversal);
        let dir = directory(path)?;
        #[cfg(test)]
        readiness::end(StartupStage::DirectoryTraversal);
        #[cfg(test)]
        readiness::start(StartupStage::LockValidation);
        let lock = match regular(&dir, LOCK, OFlag::O_RDWR, false) {
            Err(Error::UnexpectedFiles) if initialize => regular(&dir, LOCK, OFlag::O_RDWR, true)?,
            result => result?,
        };
        #[cfg(test)]
        {
            readiness::end(StartupStage::LockValidation);
            readiness::start(StartupStage::LockAcquisition);
        }
        let lock = Ownership::acquire(lock)?;
        let this = Self {
            progress: None,
            format,
            dir,
            lock,
        };
        this.check()?;
        #[cfg(test)]
        readiness::end(StartupStage::LockAcquisition);
        if initialize {
            #[cfg(test)]
            readiness::start(StartupStage::LockContentsValidation);
            let mut entries = Dir::openat(
                &this.dir,
                ".",
                OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
                Mode::empty(),
            )?;
            for entry in entries.iter() {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." && name != LOCK.as_bytes() {
                    return Err(Error::UnexpectedFiles);
                }
            }
            #[cfg(test)]
            {
                readiness::end(StartupStage::LockContentsValidation);
                readiness::start(StartupStage::LockFileSync);
            }
            this.lock.file().sync_all()?;
            #[cfg(test)]
            readiness::end(StartupStage::LockFileSync);
            #[cfg(test)]
            readiness::start(StartupStage::LockDirectorySync);
            this.dir.sync_all()?;
            #[cfg(test)]
            readiness::end(StartupStage::LockDirectorySync);
        }
        Ok(this)
    }

    pub(super) fn check(&self) -> Result<()> {
        self.lock.check_process()?;
        private_dir(&self.dir)?;
        verify(&self.dir, LOCK, self.lock.file())
    }

    pub(super) fn open_aof(&self, create: bool) -> Result<File> {
        #[cfg(test)]
        readiness::start(StartupStage::AofValidation);
        let result = regular(&self.dir, AOF, OFlag::O_RDWR | OFlag::O_APPEND, create);
        #[cfg(test)]
        if result.is_ok() {
            readiness::end(StartupStage::AofValidation);
        }
        result
    }

    pub(super) fn check_aof(&self, file: &File, end: u64) -> Result<()> {
        self.check()?;
        verify(&self.dir, AOF, file)?;
        if file.metadata()?.len() != end {
            return Err(Error::Extent);
        }
        Ok(())
    }

    pub(super) fn read_meta(&self) -> Result<Metadata> {
        let mut file = regular(&self.dir, META, OFlag::O_RDONLY, false)?;
        let mut bytes = [0; METADATA_BYTES];
        file.read_exact(&mut bytes)?;
        if file.read(&mut [0])? != 0 {
            return Err(Error::Extent);
        }
        close(file)?;
        Ok(Metadata::decode_versioned(self.format, &bytes)?)
    }

    pub(super) fn check_stale(&self) -> Result<bool> {
        if inspect(&self.dir, TEMP)?.is_none() {
            return Ok(false);
        }
        let file = regular(&self.dir, TEMP, OFlag::O_RDONLY, false)?;
        if file.metadata()?.len() > METADATA_BYTES as u64 {
            return Err(Error::UnexpectedFiles);
        }
        close(file)?;
        Ok(true)
    }

    pub(super) fn remove_stale(&self) -> Result<()> {
        if self.check_stale()? {
            unlinkat(&self.dir, TEMP, UnlinkatFlags::NoRemoveDir)?;
            #[cfg(test)]
            readiness::start(StartupStage::StaleDirectorySync);
            self.dir.sync_all()?;
            #[cfg(test)]
            readiness::end(StartupStage::StaleDirectorySync);
        }
        Ok(())
    }

    pub(super) fn publish(&self, prior: Option<Metadata>, next: Metadata) -> Result<()> {
        #[cfg(test)]
        readiness::start(StartupStage::MetadataValidation);
        self.check()?;
        let encoded = next.encode_versioned(self.format)?;
        let mut temp = regular(&self.dir, TEMP, OFlag::O_WRONLY, true)?;
        #[cfg(test)]
        {
            readiness::end(StartupStage::MetadataValidation);
            readiness::start(StartupStage::MetadataWrite);
        }
        point(Stage::MetadataWrite)?;
        write_all(&mut temp, &encoded)?;
        #[cfg(test)]
        readiness::end(StartupStage::MetadataWrite);
        self.progress();
        #[cfg(test)]
        readiness::start(StartupStage::MetadataSync);
        point(Stage::MetadataSync)?;
        temp.sync_all()?;
        #[cfg(test)]
        readiness::end(StartupStage::MetadataSync);
        self.progress();
        #[cfg(test)]
        readiness::start(StartupStage::MetadataVerification);
        verify(&self.dir, TEMP, &temp)?;
        close(temp)?;
        let flags = if let Some(old) = prior {
            if self.read_meta()? != old {
                return Err(Error::Changed);
            }
            RenameFlags::empty()
        } else {
            RenameFlags::RENAME_NOREPLACE
        };
        #[cfg(test)]
        {
            readiness::end(StartupStage::MetadataVerification);
            readiness::start(StartupStage::MetadataReplace);
        }
        point(Stage::Replace)?;
        renameat2(&self.dir, TEMP, &self.dir, META, flags)?;
        #[cfg(test)]
        readiness::end(StartupStage::MetadataReplace);
        self.progress();
        #[cfg(test)]
        readiness::start(StartupStage::MetadataDirectorySync);
        point(Stage::DirectorySync)?;
        self.dir.sync_all()?;
        self.progress();
        #[cfg(test)]
        readiness::end(StartupStage::MetadataDirectorySync);
        Ok(())
    }

    pub(super) fn backup_file(&self, name: &str, create: bool) -> Result<File> {
        regular(
            &self.dir,
            name,
            if create {
                OFlag::O_WRONLY
            } else {
                OFlag::O_RDONLY
            },
            create,
        )
    }

    pub(super) fn sync(&self) -> Result<()> {
        self.dir.sync_all()?;
        Ok(())
    }

    pub(super) fn close(self) -> Result<()> {
        drop(self.progress);
        close(self.dir)?;
        self.lock.close()
    }
}

pub(super) fn random_id() -> Result<[u8; 16]> {
    let mut random = File::from(open(
        "/dev/urandom",
        OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?);
    let stat = random.metadata()?;
    if !stat.file_type().is_char_device() || stat.rdev() != nix::sys::stat::makedev(1, 9) {
        return Err(Error::UnsafePath);
    }
    let mut database_id = [0; 16];
    random.read_exact(&mut database_id)?;
    close(random)?;
    Ok(database_id)
}

pub(super) fn initialize_observed(
    dir: &Directory,
    aof: &mut File,
    metrics: Option<&crate::metrics::Metrics>,
) -> Result<Metadata> {
    let prologue = Prologue {
        database_id: random_id()?,
    };
    point(Stage::PrologueWrite)?;
    write_all(aof, &prologue.encode_versioned(dir.format))?;
    dir.progress();
    #[cfg(test)]
    readiness::start(StartupStage::PrologueSync);
    let observation = super::BarrierObservation::new(metrics);
    point(Stage::PrologueSync)?;
    aof.sync_all()?;
    #[cfg(test)]
    readiness::end(StartupStage::PrologueSync);
    dir.progress();
    #[cfg(test)]
    readiness::start(StartupStage::PrologueDirectorySync);
    point(Stage::PrologueDirectory)?;
    dir.sync()?;
    #[cfg(test)]
    readiness::end(StartupStage::PrologueDirectorySync);
    let metadata = Metadata::initial_versioned(dir.format, prologue);
    dir.publish(None, metadata)?;
    observation.success();
    Ok(metadata)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const PROC_LIMIT: usize = 64 * 1024;

    fn bounded_proc(path: &Path, limit: usize) -> std::io::Result<(String, bool)> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)?;
        let truncated = bytes.len() > limit;
        bytes.truncate(limit);
        if truncated {
            // Discard the partial last record, including a partial PID.
            bytes.truncate(
                bytes
                    .iter()
                    .rposition(|b| b.is_ascii_whitespace())
                    .map_or(0, |i| i + 1),
            );
        }
        Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
    }

    fn lock_identity(field: &str, dev: u64, inode: u64) -> bool {
        let mut fields = field.split(':');
        let major = fields.next().and_then(|s| u64::from_str_radix(s, 16).ok());
        let minor = fields.next().and_then(|s| u64::from_str_radix(s, 16).ok());
        let ino = fields.next().and_then(|s| s.parse::<u64>().ok());
        major == Some(nix::sys::stat::major(dev))
            && minor == Some(nix::sys::stat::minor(dev))
            && ino == Some(inode)
            && fields.next().is_none()
    }

    // Snapshot matching identities only. Procfs changes while we inspect it;
    // report caps, read failures and raced descriptors as incomplete evidence.
    pub(super) fn snapshot_lock(file: &File) {
        let target = file.metadata().unwrap();
        let mut pids = std::collections::BTreeSet::from([process::id()]);
        let mut incomplete = false;
        match std::fs::read_dir("/proc/self/task") {
            Ok(tasks) => {
                for (index, task) in tasks.enumerate() {
                    if index == 256 {
                        incomplete = true;
                        break;
                    }
                    let Ok(task) = task else {
                        incomplete = true;
                        continue;
                    };
                    match bounded_proc(&task.path().join("children"), 4096) {
                        Ok((children, truncated)) => {
                            incomplete |= truncated;
                            for pid in children.split_whitespace() {
                                match pid.parse::<u32>() {
                                    Ok(pid) if pids.len() < 128 => {
                                        pids.insert(pid);
                                    }
                                    Ok(pid) if pids.contains(&pid) => (),
                                    _ => incomplete = true,
                                }
                            }
                        }
                        Err(_) => incomplete = true,
                    }
                }
            }
            Err(_) => incomplete = true,
        }
        let mut matches = 0;
        for pid in pids {
            let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
                incomplete = true;
                continue;
            };
            for (index, entry) in fds.enumerate() {
                if index == 1024 {
                    incomplete = true;
                    break;
                }
                let Ok(entry) = entry else {
                    incomplete = true;
                    continue;
                };
                let Ok(metadata) = std::fs::metadata(entry.path()) else {
                    incomplete = true;
                    continue;
                };
                if metadata.dev() == target.dev() && metadata.ino() == target.ino() {
                    if matches == 32 {
                        incomplete = true;
                        break;
                    }
                    matches += 1;
                    let fd = entry.file_name();
                    let info = bounded_proc(
                        Path::new(&format!("/proc/{pid}/fdinfo/{}", fd.to_string_lossy())),
                        4096,
                    );
                    incomplete |= !matches!(info, Ok((_, false)));
                    // The descriptor may have been replaced while reading fdinfo.
                    if !std::fs::metadata(entry.path())
                        .is_ok_and(|m| m.dev() == target.dev() && m.ino() == target.ino())
                    {
                        incomplete = true;
                        continue;
                    }
                    eprintln!("matching lock pid={pid} fd={fd:?} info={info:?}");
                }
            }
        }
        match bounded_proc(Path::new("/proc/locks"), PROC_LIMIT) {
            Ok((locks, truncated)) => {
                incomplete |= truncated;
                // Ignore an incomplete final line if the byte cap was hit.
                let locks = if truncated {
                    locks.rsplit_once('\n').map_or("", |(complete, _)| complete)
                } else {
                    &locks
                };
                for (index, line) in locks
                    .lines()
                    .filter(|line| {
                        line.split_whitespace()
                            .any(|field| lock_identity(field, target.dev(), target.ino()))
                    })
                    .enumerate()
                {
                    if index == 32 {
                        incomplete = true;
                        break;
                    }
                    eprintln!("matching lock entry {line}");
                }
                eprintln!("/proc/locks truncated={truncated}");
            }
            Err(error) => {
                incomplete = true;
                eprintln!("/proc/locks unavailable: {error}");
            }
        }
        eprintln!(
            "lock snapshot dev={} inode={} incomplete={incomplete}",
            target.dev(),
            target.ino()
        );
    }

    #[test]
    fn lock_snapshot_caps_reads_and_matches_device_and_inode() {
        let tmp = super::super::tests::Temp::new();
        let path = tmp.0.join("proc-fixture");
        std::fs::write(&path, b"123 456 789").unwrap();
        assert_eq!(bounded_proc(&path, 6).unwrap(), ("123 ".into(), true));
        assert_eq!(
            bounded_proc(&path, 11).unwrap(),
            ("123 456 789".into(), false)
        );
        let dev = nix::sys::stat::makedev(0xab, 0x1fe);
        assert!(lock_identity("ab:1fe:123", dev, 123));
        assert!(!lock_identity("ac:1fe:123", dev, 123));
        assert!(!lock_identity("ab:1ff:123", dev, 123));
        assert!(!lock_identity("ab:1fe:124", dev, 123));
        assert!(!lock_identity("ab:1fe:123:4", dev, 123));
    }

    pub(in crate::persistence) fn trace_lock(file: &File, event: &str) {
        if std::env::var_os("FERRITE_TEST_LOCK_TRACE").is_none() {
            return;
        }
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let fd = file.as_raw_fd();
        let metadata = file.metadata().unwrap();
        let flags = nix::fcntl::fcntl(file, nix::fcntl::FcntlArg::F_GETFD);
        let path = std::fs::read_link(format!("/proc/self/fd/{fd}"));
        eprintln!(
            "lock offset={:?} pid={} case={:?} event={event} path={path:?} dev={} inode={} fd={fd} fd_flags={flags:?}",
            START.get_or_init(std::time::Instant::now).elapsed(),
            process::id(),
            std::thread::current().name(),
            metadata.dev(),
            metadata.ino()
        );
    }

    #[test]
    fn inherited_lock_real_child_retention_and_death() {
        use super::super::{Durability, FileOwner, OpenMode};
        use crate::persistence::owner::tests::{memory, process as harness};
        use std::{io::stdin, os::fd::AsFd, os::unix::process::ExitStatusExt};
        const MODE: &str = "FERRITE_TEST_INHERIT_MODE";
        if let Ok(mode) = std::env::var(MODE) {
            harness::connect_child();
            let retained = File::from(stdin().as_fd().try_clone_to_owned().unwrap());
            trace_lock(&retained, "child inherited stdin");
            if mode == "death" {
                let owner = Ownership::acquire(retained).unwrap();
                harness::announce("held", "acquired");
                harness::seal_child();
                harness::await_permit();
                owner.close().unwrap();
            } else {
                let owner = Ownership {
                    file: Some(retained),
                    pid: std::env::var("FERRITE_TEST_ACQUIRING_PID")
                        .unwrap()
                        .parse()
                        .unwrap(),
                };
                if mode == "close" {
                    assert_eq!(owner.close(), Err(Error::Stopped));
                } else {
                    drop(owner);
                }
                // stdin itself still retains the same open file description.
                harness::announce("held", "foreign-guard");
                harness::await_permit();
            }
            return;
        }
        for format in [Format::V1, Format::V2] {
            let tmp = Temp::new();
            let options = memory::options(format, false);
            let open = |mode| FileOwner::open_versioned(&tmp.0, mode, Durability::Never, options);
            open(OpenMode::Initialize).unwrap().close().unwrap();
            for mode in ["close", "drop"] {
                let owner = Directory::acquire(&tmp.0, false, format).unwrap();
                let inherited = owner.clone_lock();
                assert_eq!(
                    nix::fcntl::fcntl(&inherited, nix::fcntl::FcntlArg::F_GETFD).unwrap()
                        & nix::libc::FD_CLOEXEC,
                    nix::libc::FD_CLOEXEC
                );
                let mut child = harness::Process::launch(&tmp, mode, |command| {
                    command
                        .env(MODE, mode)
                        .env("FERRITE_TEST_ACQUIRING_PID", process::id().to_string())
                        .stdin(inherited);
                });
                assert_eq!(child.expect("held").unwrap(), "foreign-guard");
                let retained = std::fs::metadata(format!("/proc/{}/fd/0", child.pid())).unwrap();
                let lock = owner.lock.file().metadata().unwrap();
                assert_eq!((retained.dev(), retained.ino()), (lock.dev(), lock.ino()));
                assert!(matches!(open(OpenMode::Reopen), Err(Error::Busy)));
                if mode == "close" {
                    owner.close().unwrap();
                } else {
                    drop(owner);
                }
                let reopened = open(OpenMode::Reopen).unwrap();
                assert!(matches!(open(OpenMode::Reopen), Err(Error::Busy)));
                child.permit();
                assert!(child.finish(false).unwrap().success());
                assert!(matches!(open(OpenMode::Reopen), Err(Error::Busy)));
                reopened.close().unwrap();
            }
            let retained = OpenOptions::new()
                .read(true)
                .write(true)
                .open(tmp.0.join(LOCK))
                .unwrap();
            let mut child = harness::Process::launch(&tmp, "death", |command| {
                command
                    .env(MODE, "death")
                    .stdin(retained.try_clone().unwrap());
            });
            assert_eq!(child.expect_terminal("held").unwrap(), "acquired");
            assert!(matches!(open(OpenMode::Reopen), Err(Error::Busy)));
            assert_eq!(
                child.finish(true).unwrap().signal(),
                Some(nix::libc::SIGKILL)
            );
            assert!(matches!(open(OpenMode::Reopen), Err(Error::Busy)));
            drop(retained);
            open(OpenMode::Reopen).unwrap().close().unwrap();
        }
    }

    use crate::persistence::owner::tests::Temp;
    use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};

    // Exercise the release boundary independently of trusted-path traversal.
    // The lock is really acquired on ext4, and the clone shares its open file
    // description just as a temporarily inherited descriptor would.
    fn acquired() -> (Temp, Directory, File, File) {
        let tmp = Temp::new();
        let path = tmp.0.join(LOCK);
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        let lock = Ownership::acquire(lock).unwrap();
        let inherited = lock.file().try_clone().unwrap();
        let contender = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        let dir = Directory {
            progress: None,
            format: Format::V1,
            dir: File::open(&tmp.0).unwrap(),
            lock,
        };
        (tmp, dir, inherited, contender)
    }

    #[test]
    fn inherited_lock_descriptor_checked_close() {
        let (tmp, dir, inherited, contender) = acquired();
        assert!(matches!(
            Ownership::acquire(contender.try_clone().unwrap()),
            Err(Error::Busy)
        ));
        assert!(matches!(
            contender.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        dir.close().unwrap();
        contender.try_lock().unwrap();
        drop(inherited);
        let next = File::open(tmp.0.join(LOCK)).unwrap();
        assert!(matches!(next.try_lock(), Err(TryLockError::WouldBlock)));
        contender.unlock().unwrap();
    }

    #[test]
    fn inherited_lock_descriptor_implicit_drop() {
        let (tmp, dir, inherited, contender) = acquired();
        assert!(matches!(
            contender.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        drop(dir);
        contender.try_lock().unwrap();
        drop(inherited);
        let next = File::open(tmp.0.join(LOCK)).unwrap();
        assert!(matches!(next.try_lock(), Err(TryLockError::WouldBlock)));
        contender.unlock().unwrap();
    }

    #[test]
    fn inherited_lock_descriptor_foreign_process_cannot_unlock() {
        for checked_close in [false, true] {
            let (_tmp, mut dir, inherited, contender) = acquired();
            // Model disposal in a different process without using fork in
            // the multithreaded test harness.
            dir.lock.pid = process::id() ^ 1;
            if checked_close {
                assert_eq!(dir.close(), Err(Error::Stopped));
            } else {
                drop(dir);
            }
            assert!(matches!(
                contender.try_lock(),
                Err(TryLockError::WouldBlock)
            ));
            drop(inherited);
            contender.try_lock().unwrap();
            contender.unlock().unwrap();
        }
    }
}
