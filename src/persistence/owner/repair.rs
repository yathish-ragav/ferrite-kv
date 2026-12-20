//! Offline, operator-directed truncation. Review holds both locks. No
//! candidate bytes are ever appended or installed as database state.
use super::{Directory, Durability, Error, FileOwner, Result, Stage, point, write_all};
use crate::{
    persistence::{
        Format, HEADER_BYTES, MAX_RECORD_BYTES, Metadata, Prefix, RecordHeader, ReplayOptions,
        TRAILER_BYTES, Tail, crc32c, decode_record_versioned, prefix, replay,
    },
    storage::{Clock, MemoryPolicy, ShardCount, StorageLimits, SystemClock},
};
use nix::unistd::close;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::Path,
};

const ORIGINAL_AOF: &str = "original.aof";
const ORIGINAL_META: &str = "original.meta";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepairEvidence {
    /// Binds approval to this locked review, even for an identical later copy.
    pub review_id: [u8; 16],
    pub format: Format,
    pub database_id: [u8; 16],
    pub prefix: Prefix,
    pub tail_bytes: u64,
    pub tail_crc: u32,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    inode: u64,
    size: u64,
    change: (i64, i64),
}
fn stamp(file: &File) -> Result<Stamp> {
    let stat = file.metadata()?;
    Ok(Stamp {
        inode: stat.ino(),
        size: stat.len(),
        change: (stat.ctime(), stat.ctime_nsec()),
    })
}

pub struct RepairReview<'a> {
    aof: File,
    backup: Directory,
    dir: Directory,
    metadata: Metadata,
    options: ReplayOptions,
    witness: Option<&'a [u8]>,
    evidence: RepairEvidence,
    original: Stamp,
    copy: Stamp,
}

impl<'a> RepairReview<'a> {
    /// Validate a torn suffix and preserve both original files in a separate
    /// empty directory. If the payload itself is incomplete, require an
    /// exact possible format-1 record as a witness of semantic feasibility.
    pub fn inspect(
        path: &Path,
        preservation: &Path,
        limits: StorageLimits,
        shards: ShardCount,
        witness: Option<&'a [u8]>,
    ) -> Result<Self> {
        Self::inspect_versioned(
            path,
            preservation,
            ReplayOptions {
                format: Format::V1,
                limits,
                shards,
                policy: MemoryPolicy::default(),
            },
            witness,
        )
    }

    /// Explicit selected format, historical limits and live policy.
    pub fn inspect_versioned(
        path: &Path,
        preservation: &Path,
        options: ReplayOptions,
        witness: Option<&'a [u8]>,
    ) -> Result<Self> {
        options
            .limits
            .validate()
            .map_err(|_| Error::RepairRefused)?;
        if options.format == Format::V1 && options.policy.evicts() {
            return Err(Error::RepairRefused);
        }
        let dir = Directory::acquire(path, false, options.format)?;
        let mut aof = dir.open_aof(false)?;
        let original = stamp(&aof)?;
        let metadata = dir.read_meta()?;
        dir.check_stale()?;
        let evidence = validate(
            &mut aof,
            metadata,
            options,
            witness,
            super::files::random_id()?,
        )?;
        dir.check_aof(&aof, original.size)?;
        let backup = Directory::acquire(preservation, true, options.format)?;
        point(Stage::Preserve)?;
        let mut data = backup.backup_file(ORIGINAL_AOF, true)?;
        aof.rewind()?;
        let mut remaining = original.size;
        let mut buf = [0; 16384];
        while remaining > 0 {
            let count = remaining.min(buf.len() as u64) as usize;
            aof.read_exact(&mut buf[..count])?;
            write_all(&mut data, &buf[..count])?;
            remaining -= count as u64;
        }
        point(Stage::BackupDataSync)?;
        data.sync_all()?;
        let copy = stamp(&data)?;
        close(data)?;
        let mut meta = backup.backup_file(ORIGINAL_META, true)?;
        write_all(&mut meta, &metadata.encode_versioned(options.format)?)?;
        point(Stage::BackupMetadataSync)?;
        meta.sync_all()?;
        close(meta)?;
        point(Stage::BackupDirectorySync)?;
        backup.sync()?;
        point(Stage::Preserved)?;
        let mut review = Self {
            dir,
            aof,
            backup,
            metadata,
            options,
            witness,
            evidence,
            original,
            copy,
        };
        review.compare()?;
        Ok(review)
    }

    #[cfg(test)]
    pub(super) fn clone_locks(&self) -> (File, File) {
        (self.dir.clone_lock(), self.backup.clone_lock())
    }

    pub fn evidence(&self) -> RepairEvidence {
        self.evidence
    }

    fn compare(&mut self) -> Result<()> {
        self.dir.check_stale()?;
        self.backup.check()?;
        let mut data = self.backup.backup_file(ORIGINAL_AOF, false)?;
        if stamp(&data)? != self.copy || self.copy.size != self.original.size {
            return Err(Error::Changed);
        }
        self.aof.rewind()?;
        let mut left = [0; 16384];
        let mut right = [0; 16384];
        let mut remaining = self.original.size;
        while remaining > 0 {
            let n = remaining.min(left.len() as u64) as usize;
            data.read_exact(&mut left[..n])?;
            self.aof.read_exact(&mut right[..n])?;
            if left[..n] != right[..n] {
                return Err(Error::Changed);
            }
            remaining -= n as u64;
        }
        close(data)?;
        let mut meta = self.backup.backup_file(ORIGINAL_META, false)?;
        let mut buf = self.metadata.encode_versioned(self.options.format)?;
        meta.read_exact(&mut buf)?;
        if meta.read(&mut [0])? != 0
            || buf != self.metadata.encode_versioned(self.options.format)?
            || self.dir.read_meta()? != self.metadata
        {
            return Err(Error::Changed);
        }
        close(meta)?;
        self.dir.check_aof(&self.aof, self.original.size)?;
        if stamp(&self.aof)? != self.original {
            return Err(Error::Changed);
        }
        Ok(())
    }

    /// Destructive. Call only after explicit operator approval of this
    /// review's database, prefix and tail. Returns no writable handle.
    pub fn authorize_truncation(mut self, approved: RepairEvidence) -> Result<()> {
        if approved != self.evidence {
            return Err(Error::RepairRefused);
        }
        let repeated = validate(
            &mut self.aof,
            self.metadata,
            self.options,
            self.witness,
            self.evidence.review_id,
        )?;
        if repeated != approved || SystemClock.unix_ms().is_none() {
            return Err(Error::RepairRefused);
        }
        self.compare()?;
        point(Stage::Truncate)?;
        self.aof.set_len(approved.prefix.end_offset)?;
        point(Stage::Truncated)?;
        point(Stage::RepairSync)?;
        self.aof.sync_all()?;
        self.backup.close()?;
        let owner = FileOwner::recover(
            self.dir,
            self.aof,
            self.metadata,
            Durability::Always,
            self.options,
            SystemClock,
        )?;
        owner.close()
    }
}

fn validate(
    aof: &mut File,
    metadata: Metadata,
    options: ReplayOptions,
    witness: Option<&[u8]>,
    review_id: [u8; 16],
) -> Result<RepairEvidence> {
    aof.rewind()?;
    let extent = aof.metadata()?.len();
    let (mut store, scan) =
        replay::replay_prefix_versioned(&mut *aof, extent, metadata, options, SystemClock)?;
    let Tail::PossibleIncomplete { bytes } = scan.tail else {
        return Err(Error::RepairRefused);
    };
    let n = usize::try_from(bytes).map_err(|_| Error::Extent)?;
    if n >= MAX_RECORD_BYTES {
        return Err(Error::RepairRefused);
    }
    let mut tail = Vec::new();
    tail.try_reserve_exact(MAX_RECORD_BYTES)
        .map_err(|_| Error::RepairRefused)?;
    tail.resize(n, 0);
    aof.seek(SeekFrom::Start(scan.prefix.end_offset))?;
    aof.read_exact(&mut tail)?;
    let tail_crc = crc32c(&tail);
    let candidate = if let Some(full) = witness {
        if full.len() <= n || full.len() > MAX_RECORD_BYTES || !full.starts_with(&tail) {
            return Err(Error::RepairRefused);
        }
        full
    } else {
        // Only a missing checksum suffix can be inferred unambiguously.
        let raw = tail.get(..HEADER_BYTES).ok_or(Error::RepairRefused)?;
        let end =
            RecordHeader::decode_versioned(options.format, raw)?.record_len()? - TRAILER_BYTES;
        let body = tail.get(..end).ok_or(Error::RepairRefused)?;
        let checksum = crc32c(body).to_be_bytes();
        if !checksum.starts_with(&tail[end..]) {
            return Err(Error::RepairRefused);
        }
        tail.extend_from_slice(&checksum[n - end..]);
        &tail
    };
    let record = decode_record_versioned(options.format, candidate)?;
    prefix::validate_header(record.header, scan.prefix, metadata.floor)?;
    replay::apply_record(
        &mut store,
        options.format,
        record.header.time,
        &record.effect,
    )
    .map_err(|_| Error::RepairRefused)?;
    Ok(RepairEvidence {
        review_id,
        format: options.format,
        database_id: metadata.database_id,
        prefix: scan.prefix,
        tail_bytes: bytes,
        tail_crc,
    })
}
