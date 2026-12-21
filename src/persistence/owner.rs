//! Blocking Linux file owner. Drive from one thread. Call `close` for a
//! checked shutdown. Dropping the owner models loss of the process.
#[cfg(test)]
use super::runtime::readiness::{self, Stage as StartupStage};
use super::{
    CodecError, Format, MAX_BULK, MAX_RECORD_BYTES, Metadata, Prefix, RecordHeader, ReplayError,
    ReplayOptions, format, replay,
};
use crate::metrics::{Field, Metrics};
use crate::storage::{
    Clock, ExpireError, MemoryPolicy, ShardCount, StorageError, StorageLimits, SystemClock, Ttl,
    exclusive::{Exclusive, PrepareError, Prepared, composite::PreparedComposite},
};
use bytes::Bytes;
use files::Directory;
use std::sync::Arc;
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    path::Path,
    time::{Duration, Instant},
};

mod files;
mod repair;
pub use repair::{RepairEvidence, RepairReview};
#[cfg(test)]
pub(crate) mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    Initialize,
    Reopen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    Always,
    Everysec,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    Storage(StorageError),
    Expire(ExpireError),
    Arguments,
}

/// Only a rejection leaves a running owner available for another turn.
/// Errors contain no path, record or argument bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Rejected(Rejection),
    Stopped,
    Busy,
    UnsafePath,
    UnsupportedFilesystem,
    UnexpectedFiles,
    Changed,
    Extent,
    Exhausted,
    Invariant,
    RepairRefused,
    Io(io::ErrorKind),
    Codec(CodecError),
    Replay(ReplayError),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "persistence error ({self:?})")
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}
impl From<nix::errno::Errno> for Error {
    fn from(e: nix::errno::Errno) -> Self {
        io::Error::from(e).into()
    }
}
impl From<CodecError> for Error {
    fn from(e: CodecError) -> Self {
        Self::Codec(e)
    }
}
impl From<ReplayError> for Error {
    fn from(e: ReplayError) -> Self {
        Self::Replay(e)
    }
}
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    PrologueWrite,
    PrologueSync,
    PrologueDirectory,
    MetadataWrite,
    MetadataSync,
    Replace,
    DirectorySync,
    Replay,
    #[cfg(test)]
    ScratchReserve,
    AofSync,
    Encode,
    Append,
    Apply,
    Applied,
    #[cfg(test)]
    PartialApply,
    Release,
    Close,
    Preserve,
    BackupDataSync,
    BackupMetadataSync,
    BackupDirectorySync,
    Preserved,
    Truncate,
    Truncated,
    RepairSync,
}

#[inline]
fn point(stage: Stage) -> Result<()> {
    #[cfg(test)]
    tests::checkpoint(stage)?;
    #[cfg(not(test))]
    let _ = stage;
    Ok(())
}

#[cfg(test)]
pub(crate) fn composite_victims_removed() {
    point(Stage::PartialApply).expect("injected composite application interruption");
}

pub(super) fn monotonic() -> Instant {
    #[cfg(test)]
    if let Some(now) = tests::NOW.get() {
        return now;
    }
    Instant::now()
}

/// Report completed work. Only private recovery may act on the stop flag.
pub(super) type Progress = Box<dyn Fn() -> bool + Send + Sync>;

struct RecoveryReader<'a> {
    dir: &'a Directory,
    file: &'a mut File,
    cancelled: bool,
}

impl Read for RecoveryReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        if self.dir.progress() {
            self.cancelled = true;
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(n)
    }
}

fn write_all(writer: &mut impl Write, bytes: &[u8]) -> Result<()> {
    write_progress(writer, bytes, || {})
}

fn write_progress(writer: &mut impl Write, mut bytes: &[u8], progress: impl Fn()) -> Result<()> {
    while !bytes.is_empty() {
        match writer.write(bytes) {
            Ok(0) => return Err(Error::Io(io::ErrorKind::WriteZero)),
            Ok(n) => {
                bytes = bytes.get(n..).ok_or(Error::Extent)?;
                // Complete append goes straight to acceptance and application.
                if !bytes.is_empty() {
                    progress();
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

struct BarrierObservation<'a> {
    metrics: Option<&'a Metrics>,
    started: Option<Instant>,
}
impl<'a> BarrierObservation<'a> {
    fn new(metrics: Option<&'a Metrics>) -> Self {
        Self {
            metrics,
            started: Some(Instant::now()),
        }
    }
    fn success(mut self) {
        let started = self.started.take().expect("one barrier completion");
        if let Some(m) = self.metrics {
            m.inc(Field::AofBarriersTotal);
            m.duration(Field::AofBarrierUsTotal, started.elapsed());
        }
    }
}
impl Drop for BarrierObservation<'_> {
    fn drop(&mut self) {
        if self.started.is_some()
            && let Some(m) = self.metrics
        {
            m.inc(Field::AofBarrierFailuresTotal);
        }
    }
}

const _: () = assert!(
    std::mem::size_of::<BarrierObservation<'_>>() + std::mem::size_of::<Arc<Metrics>>() <= 32
);

struct Journal {
    aof: File,
    dir: Directory,
    accepted: Prefix,
    installed: Metadata,
    policy: Durability,
    due: Option<Instant>,
    buffer: Vec<u8>,
    metrics: Option<Arc<Metrics>>,
}

impl Journal {
    fn check(&self) -> Result<()> {
        self.dir.check_aof(&self.aof, self.accepted.end_offset)?;
        if self.dir.read_meta()? != self.installed {
            return Err(Error::Changed);
        }
        Ok(())
    }

    fn publish_floor(&mut self, time: u64) -> Result<()> {
        if time < self.installed.floor {
            return Err(Error::Invariant);
        }
        if time > self.installed.floor {
            let next = Metadata {
                floor: time,
                ..self.installed
            };
            self.dir.publish(Some(self.installed), next)?;
            self.installed = next;
        }
        Ok(())
    }

    fn barrier(&mut self, floor: u64) -> Result<()> {
        let metrics = self.metrics.clone();
        let observation = BarrierObservation::new(metrics.as_deref());
        self.barrier_inner(floor)?;
        if let Some(m) = &metrics {
            m.set(
                Field::AofSynchronizedSequence,
                self.installed.synchronized_sequence,
            );
            m.set(
                Field::AofDirtyRecords,
                self.accepted.sequence - self.installed.synchronized_sequence,
            );
        }
        observation.success();
        Ok(())
    }

    fn barrier_inner(&mut self, floor: u64) -> Result<()> {
        self.check()?;
        let p = self.accepted;
        if p.sequence < self.installed.synchronized_sequence
            || p.sequence.cmp(&self.installed.synchronized_sequence)
                != p.end_offset.cmp(&self.installed.synchronized_end)
            || (p.sequence == self.installed.synchronized_sequence
                && p.checksum != self.installed.synchronized_crc)
            || floor < self.installed.floor
            || floor < p.time
        {
            return Err(Error::Invariant);
        }
        #[cfg(test)]
        readiness::start(StartupStage::AofSync);
        point(Stage::AofSync)?;
        self.aof.sync_all()?;
        #[cfg(test)]
        readiness::end(StartupStage::AofSync);
        self.dir.progress();
        #[cfg(test)]
        readiness::start(StartupStage::BarrierValidation);
        self.dir.check_aof(&self.aof, p.end_offset)?;
        #[cfg(test)]
        readiness::end(StartupStage::BarrierValidation);
        let next = Metadata {
            floor,
            synchronized_sequence: p.sequence,
            synchronized_end: p.end_offset,
            synchronized_crc: p.checksum,
            ..self.installed
        };
        self.dir.publish(Some(self.installed), next)?;
        self.installed = next;
        self.due = None;
        Ok(())
    }

    fn commit(&mut self, plan: Prepared<'_, '_>) -> Result<usize> {
        let time = plan.time();
        let Some(effect) = plan.effect() else {
            self.publish_floor(time)?;
            return Ok(plan.apply());
        };
        let sequence = self.next_sequence()?;
        point(Stage::Encode)?;
        let (header, checksum) = format::encode_legacy_into(
            &mut self.buffer,
            self.dir.format,
            sequence,
            time,
            self.accepted.checksum,
            effect,
        )?;
        self.append_apply(header, checksum, || plan.apply())
    }

    fn commit_composite(&mut self, mut plan: PreparedComposite<'_, '_>) -> Result<()> {
        let time = plan.time();
        let sequence = self.next_sequence()?;
        point(Stage::Encode)?;
        let (header, checksum) = format::encode_into_versioned(
            &mut self.buffer,
            self.dir.format,
            sequence,
            time,
            self.accepted.checksum,
            &plan.effect(),
        )?;
        self.append_apply(header, checksum, || plan.apply())
    }

    fn next_sequence(&self) -> Result<u64> {
        self.accepted
            .sequence
            .checked_add(1)
            .ok_or(Error::Exhausted)
    }

    fn append_apply<T>(
        &mut self,
        header: RecordHeader,
        checksum: u32,
        apply: impl FnOnce() -> T,
    ) -> Result<T> {
        let time = header.time;
        let sequence = header.sequence;
        let end_offset = header.end_offset(self.accepted.end_offset)?;
        self.publish_floor(time)?;
        self.dir.check_aof(&self.aof, self.accepted.end_offset)?;
        point(Stage::Append)?;
        #[cfg(test)]
        let writer = &mut tests::Scripted(&mut self.aof);
        #[cfg(not(test))]
        let writer = &mut self.aof;
        write_progress(writer, &self.buffer, || {
            self.dir.progress();
        })?;
        self.accepted = Prefix {
            sequence,
            time,
            end_offset,
            checksum,
        };
        if let Some(m) = &self.metrics {
            m.set(Field::AofAppendedSequence, sequence);
            m.set(Field::AofEndBytes, end_offset);
            m.set(
                Field::AofDirtyRecords,
                sequence - self.installed.synchronized_sequence,
            );
            m.inc(Field::AofAppendsTotal);
        }
        let completed = monotonic();
        point(Stage::Apply)?;
        let result = apply();
        if let Some(m) = &self.metrics {
            m.set(Field::AofAppliedSequence, sequence);
        }
        point(Stage::Applied)?;
        self.dir.progress();
        self.dir.check_aof(&self.aof, end_offset)?;
        match self.policy {
            Durability::Always => self.barrier(time)?,
            Durability::Everysec if self.due.is_none() => {
                self.due = Some(
                    completed
                        .checked_add(Duration::from_secs(1))
                        .ok_or(Error::Exhausted)?,
                );
            }
            _ => {}
        }
        Ok(result)
    }
}

#[must_use = "call close for checked shutdown"]
pub struct FileOwner {
    store: Exclusive,
    journal: Journal,
    stopped: bool,
    cursor: usize,
}

impl FileOwner {
    /// The directory must already exist. Neither mode falls back to the other.
    pub fn open(
        path: &Path,
        mode: OpenMode,
        policy: Durability,
        limits: StorageLimits,
        shards: ShardCount,
    ) -> Result<Self> {
        Self::open_with_clock(path, mode, policy, limits, shards, SystemClock)
    }

    fn open_with_clock(
        path: &Path,
        mode: OpenMode,
        policy: Durability,
        limits: StorageLimits,
        shards: ShardCount,
        clock: impl Clock + 'static,
    ) -> Result<Self> {
        Self::open_observed_versioned(
            path,
            mode,
            policy,
            ReplayOptions {
                format: Format::V1,
                limits,
                shards,
                policy: MemoryPolicy::default(),
            },
            clock,
            None,
        )
    }

    /// Explicit format and memory policy for initialization and reopen.
    pub fn open_versioned(
        path: &Path,
        mode: OpenMode,
        policy: Durability,
        options: ReplayOptions,
    ) -> Result<Self> {
        Self::open_observed_versioned(path, mode, policy, options, SystemClock, None)
    }

    #[cfg(test)]
    pub(super) fn open_observed(
        path: &Path,
        mode: OpenMode,
        policy: Durability,
        limits: StorageLimits,
        shards: ShardCount,
        clock: impl Clock + 'static,
        progress: Option<Progress>,
    ) -> Result<Self> {
        Self::open_observed_versioned(
            path,
            mode,
            policy,
            ReplayOptions {
                format: Format::V1,
                limits,
                shards,
                policy: MemoryPolicy::default(),
            },
            clock,
            progress,
        )
    }

    pub(super) fn open_observed_versioned(
        path: &Path,
        mode: OpenMode,
        policy: Durability,
        options: ReplayOptions,
        clock: impl Clock + 'static,
        progress: Option<Progress>,
    ) -> Result<Self> {
        Self::open_with_metrics(path, mode, policy, options, clock, progress, None)
    }

    pub(super) fn open_with_metrics(
        path: &Path,
        mode: OpenMode,
        policy: Durability,
        options: ReplayOptions,
        clock: impl Clock + 'static,
        progress: Option<Progress>,
        metrics: Option<Arc<Metrics>>,
    ) -> Result<Self> {
        if options.format == Format::V1 && options.policy.evicts() {
            return Err(Error::Rejected(Rejection::Arguments));
        }
        options
            .limits
            .validate()
            .map_err(|e| Error::Rejected(Rejection::Storage(e)))?;
        let create = mode == OpenMode::Initialize;
        let mut dir = Directory::acquire(path, create, options.format)?;
        dir.progress = progress;
        if dir.progress() {
            dir.close()?;
            return Err(Error::Stopped);
        }
        let mut aof = dir.open_aof(create)?;
        let meta = if create {
            #[cfg(test)]
            readiness::start(StartupStage::Initialization);
            let metadata = files::initialize_observed(&dir, &mut aof, metrics.as_deref())?;
            #[cfg(test)]
            readiness::end(StartupStage::Initialization);
            metadata
        } else {
            dir.read_meta()?
        };
        Self::recover_with_metrics(dir, aof, meta, policy, options, clock, metrics)
    }

    fn recover(
        dir: Directory,
        aof: File,
        installed: Metadata,
        policy: Durability,
        options: ReplayOptions,
        clock: impl Clock + 'static,
    ) -> Result<Self> {
        Self::recover_with_metrics(dir, aof, installed, policy, options, clock, None)
    }

    fn recover_with_metrics(
        dir: Directory,
        mut aof: File,
        installed: Metadata,
        policy: Durability,
        options: ReplayOptions,
        clock: impl Clock + 'static,
        metrics: Option<Arc<Metrics>>,
    ) -> Result<Self> {
        #[cfg(test)]
        readiness::start(StartupStage::Replay);
        let extent = aof.metadata()?.len();
        aof.rewind()?;
        point(Stage::Replay)?;
        if dir.progress() {
            nix::unistd::close(aof)?;
            dir.close()?;
            return Err(Error::Stopped);
        }
        let mut reader = RecoveryReader {
            dir: &dir,
            file: &mut aof,
            cancelled: false,
        };
        let result = replay::replay_versioned_observed(
            &mut reader,
            extent,
            &installed.encode_versioned(options.format)?,
            options,
            clock,
            metrics.as_deref(),
        );
        if reader.cancelled {
            nix::unistd::close(aof)?;
            dir.close()?;
            return Err(Error::Stopped);
        }
        let (mut store, accepted) = result?;
        #[cfg(test)]
        readiness::end(StartupStage::Replay);
        if dir.progress() {
            nix::unistd::close(aof)?;
            dir.close()?;
            return Err(Error::Stopped);
        }
        #[cfg(test)]
        readiness::start(StartupStage::RecoveryValidation);
        dir.check_aof(&aof, extent)?;
        if dir.read_meta()? != installed {
            return Err(Error::Changed);
        }
        dir.remove_stale()?;
        #[cfg(test)]
        readiness::end(StartupStage::RecoveryValidation);
        #[cfg(test)]
        readiness::start(StartupStage::ScratchReserve);
        let mut buffer = Vec::new();
        #[cfg(test)]
        point(Stage::ScratchReserve).map_err(|_| CodecError::Allocation)?;
        buffer
            .try_reserve_exact(MAX_RECORD_BYTES)
            .map_err(|_| CodecError::Allocation)?;
        #[cfg(test)]
        readiness::end(StartupStage::ScratchReserve);
        let mut journal = Journal {
            aof,
            dir,
            installed,
            accepted,
            policy,
            due: None,
            buffer,
            metrics: metrics.clone(),
        };
        // All policies require a clean recovery barrier, even on an empty pair.
        #[cfg(test)]
        readiness::start(StartupStage::RecoveryBarrier);
        journal.barrier(store.floor())?;
        if let Some(m) = metrics {
            m.set(Field::AofAppendedSequence, accepted.sequence);
            m.set(Field::AofAppliedSequence, accepted.sequence);
            m.set(Field::AofEndBytes, accepted.end_offset);
            store.attach_metrics(m.clone());
            m.recovered();
        }
        #[cfg(test)]
        readiness::end(StartupStage::RecoveryComplete);
        Ok(Self {
            store,
            journal,
            stopped: false,
            cursor: 0,
        })
    }

    /// Last accepted in-memory boundary and last fully published metadata.
    /// A fatal error makes this owner unusable even if caught by the caller.
    pub fn status(&self) -> Result<(Prefix, Metadata)> {
        if self.stopped {
            return Err(Error::Stopped);
        }
        Ok((self.journal.accepted, self.journal.installed))
    }

    /// Arm the caller's idle wakeup for this absolute monotonic instant.
    pub fn sync_deadline(&self) -> Result<Option<Instant>> {
        if self.stopped {
            return Err(Error::Stopped);
        }
        Ok(self.journal.due)
    }

    /// Idle driver for a blocking caller. Returns immediately if clean.
    pub fn wait_for_sync(&mut self) -> Result<()> {
        if let Some(at) = self.sync_deadline()? {
            while let Some(remaining) = at.checked_duration_since(monotonic()) {
                if remaining.is_zero() {
                    break;
                }
                #[cfg(test)]
                if tests::NOW.get().is_some() {
                    tests::NOW.set(Some(at));
                    break;
                }
                std::thread::sleep(remaining);
            }
        }
        self.sync_if_due()
    }

    pub fn sync_if_due(&mut self) -> Result<()> {
        self.turn(|_| Ok(()))
    }

    fn turn<T>(&mut self, op: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.stopped {
            return Err(Error::Stopped);
        }
        // Poison first, including if application unwinds. Only a completed
        // turn or known rejection may reopen admission.
        self.stopped = true;
        self.journal.check()?;
        if self.journal.due.is_some_and(|due| monotonic() >= due) {
            self.journal.barrier(self.store.floor())?;
        }
        let result = op(self);
        if let (Err(Error::Rejected(Rejection::Storage(error))), Some(m)) =
            (&result, &self.journal.metrics)
        {
            m.storage_rejection(*error);
        }
        if result.is_ok() || matches!(result, Err(Error::Rejected(_))) {
            self.journal.publish_floor(self.store.floor())?;
            point(Stage::Release)?;
            self.stopped = false;
        }
        result
    }

    fn mutate<'a>(
        &mut self,
        prepare: impl for<'s> FnOnce(
            &'s mut Exclusive,
        ) -> std::result::Result<Prepared<'s, 'a>, PrepareError>,
    ) -> Result<usize> {
        let plan = prepare(&mut self.store).map_err(reject_preparation)?;
        self.journal.commit(plan)
    }

    pub fn set(&mut self, key: &[u8], value: &[u8]) -> Result<()> {
        self.turn(|s| {
            if s.journal.dir.format == Format::V2 {
                let plan = s
                    .store
                    .prepare_composite(key, value, None)
                    .map_err(reject_preparation)?;
                s.journal.commit_composite(plan)
            } else {
                s.mutate(|db| db.prepare_set(key, value)).map(|_| ())
            }
        })
    }
    pub fn del(&mut self, keys: &[&[u8]]) -> Result<usize> {
        self.turn(|s| s.mutate(|db| db.prepare_del(keys, None)))
    }
    pub fn expire(&mut self, key: &[u8], seconds: i64) -> Result<bool> {
        self.turn(|s| {
            s.mutate(|db| db.prepare_expire(key, seconds))
                .map(|n| n != 0)
        })
    }
    pub fn get(&mut self, key: &[u8]) -> Result<Option<Bytes>> {
        self.turn(|s| {
            check_key(key)?;
            Ok(s.store.get(key))
        })
    }
    pub fn ttl(&mut self, key: &[u8]) -> Result<Ttl> {
        self.turn(|s| {
            check_key(key)?;
            Ok(s.store.ttl(key))
        })
    }
    pub fn exists(&mut self, keys: &[&[u8]]) -> Result<usize> {
        self.turn(|s| {
            super::effect::validate_batch_bounds(keys, b"EXISTS")
                .map_err(|_| Error::Rejected(Rejection::Arguments))?;
            Ok(s.store.exists(keys))
        })
    }
    pub fn dbsize(&mut self) -> Result<usize> {
        self.turn(|s| Ok(s.store.dbsize()))
    }
    pub(super) fn take_clock_failure(&self) -> bool {
        self.store.take_clock_failure()
    }

    pub fn maintain(&mut self) -> Result<usize> {
        self.turn(|s| {
            s.store
                .maintain(&mut s.cursor, |time| s.journal.publish_floor(time))
        })
    }

    /// Close the data descriptor before the directory and lock. A failed
    /// owner performs no further writes, including on drop.
    pub fn close(mut self) -> Result<()> {
        if self.stopped {
            return Err(Error::Stopped);
        }
        self.journal.check()?;
        let dirty = self.journal.installed.synchronized_sequence != self.journal.accepted.sequence;
        match self.journal.policy {
            Durability::Everysec if dirty => self.journal.barrier(self.store.floor())?,
            Durability::Always if dirty => return Err(Error::Invariant),
            _ => {}
        }
        point(Stage::Close)?;
        #[cfg(test)]
        tests::integrated_close(&mut self);
        nix::unistd::close(self.journal.aof)?;
        self.journal.dir.close()
    }
}

fn reject_preparation(e: PrepareError) -> Error {
    match e {
        PrepareError::Storage(e) => Error::Rejected(Rejection::Storage(e)),
        PrepareError::Expire(e) => Error::Rejected(Rejection::Expire(e)),
        PrepareError::Format(CodecError::Length | CodecError::Effect) => {
            Error::Rejected(Rejection::Arguments)
        }
        _ => Error::Invariant,
    }
}

fn check_key(key: &[u8]) -> Result<()> {
    if key.len() > MAX_BULK {
        return Err(Error::Rejected(Rejection::Arguments));
    }
    Ok(())
}
