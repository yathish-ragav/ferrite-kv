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
        if parts.peek().is_none() {
            private_dir(&child)?;
            filesystem(&child)?;
            parent.sync_all()?;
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
        file.try_lock().map_err(|e| match e {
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
        file.unlock()?;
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
            let _ = file.unlock();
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
        self.lock.file().try_clone().unwrap()
    }

    pub(super) fn progress(&self) -> bool {
        self.progress.as_ref().is_some_and(|report| report())
    }

    pub(super) fn acquire(path: &Path, initialize: bool, format: Format) -> Result<Self> {
        let dir = directory(path)?;
        let lock = match regular(&dir, LOCK, OFlag::O_RDWR, false) {
            Err(Error::UnexpectedFiles) if initialize => regular(&dir, LOCK, OFlag::O_RDWR, true)?,
            result => result?,
        };
        let lock = Ownership::acquire(lock)?;
        let this = Self {
            progress: None,
            format,
            dir,
            lock,
        };
        this.check()?;
        if initialize {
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
            this.lock.file().sync_all()?;
            this.dir.sync_all()?;
        }
        Ok(this)
    }

    pub(super) fn check(&self) -> Result<()> {
        self.lock.check_process()?;
        private_dir(&self.dir)?;
        verify(&self.dir, LOCK, self.lock.file())
    }

    pub(super) fn open_aof(&self, create: bool) -> Result<File> {
        regular(&self.dir, AOF, OFlag::O_RDWR | OFlag::O_APPEND, create)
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
            self.dir.sync_all()?;
        }
        Ok(())
    }

    pub(super) fn publish(&self, prior: Option<Metadata>, next: Metadata) -> Result<()> {
        self.check()?;
        let encoded = next.encode_versioned(self.format)?;
        let mut temp = regular(&self.dir, TEMP, OFlag::O_WRONLY, true)?;
        point(Stage::MetadataWrite)?;
        write_all(&mut temp, &encoded)?;
        self.progress();
        point(Stage::MetadataSync)?;
        temp.sync_all()?;
        self.progress();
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
        point(Stage::Replace)?;
        renameat2(&self.dir, TEMP, &self.dir, META, flags)?;
        self.progress();
        point(Stage::DirectorySync)?;
        self.dir.sync_all()?;
        self.progress();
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

pub(super) fn initialize(dir: &Directory, aof: &mut File) -> Result<Metadata> {
    let prologue = Prologue {
        database_id: random_id()?,
    };
    point(Stage::PrologueWrite)?;
    write_all(aof, &prologue.encode_versioned(dir.format))?;
    dir.progress();
    point(Stage::PrologueSync)?;
    aof.sync_all()?;
    dir.progress();
    point(Stage::PrologueDirectory)?;
    dir.sync()?;
    let metadata = Metadata::initial_versioned(dir.format, prologue);
    dir.publish(None, metadata)?;
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;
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
