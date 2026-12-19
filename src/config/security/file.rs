//! Read-only descriptor walk. Operators must exclude concurrent changes and
//! bind-mount aliases, and keep credentials outside persistence/repair trees.
use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

use nix::{
    fcntl::{AtFlags, OFlag, open, openat},
    sys::stat::{FileStat, Mode, SFlag, fstatat},
    unistd::geteuid,
};

use super::{ConfigError, Credential, PASSWORD_BYTES};

type Result<T> = std::result::Result<T, ConfigError>;
const INVALID: ConfigError = ConfigError::InvalidSecurity;
type Identity = (u64, u64);

fn absolute(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.as_os_str().as_encoded_bytes().contains(&0)
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err(INVALID);
    }
    Ok(())
}

fn walk(path: &Path) -> Result<(File, Vec<Identity>)> {
    absolute(path)?;
    let flags = OFlag::O_DIRECTORY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW;
    let mut dir = File::from(open("/", flags, Mode::empty()).map_err(|_| INVALID)?);
    let mut identities = Vec::new();
    let uid = geteuid().as_raw();
    for part in path.components().skip(1) {
        let Component::Normal(name) = part else {
            return Err(INVALID);
        };
        let stat = dir.metadata().map_err(|_| INVALID)?;
        // Match M4's trusted ancestor and sticky root-owned directory rules.
        if (stat.uid() != 0 && stat.uid() != uid)
            || (stat.mode() & 0o022 != 0 && !(stat.uid() == 0 && stat.mode() & 0o1000 != 0))
        {
            return Err(INVALID);
        }
        identities.push((stat.dev(), stat.ino()));
        let before = fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| INVALID)?;
        if SFlag::from_bits_truncate(before.st_mode) != SFlag::S_IFDIR {
            return Err(INVALID);
        }
        let child = File::from(openat(&dir, name, flags, Mode::empty()).map_err(|_| INVALID)?);
        let after = child.metadata().map_err(|_| INVALID)?;
        if !after.is_dir() || (after.dev(), after.ino()) != (before.st_dev, before.st_ino) {
            return Err(INVALID);
        }
        dir = child;
    }
    let stat = dir.metadata().map_err(|_| INVALID)?;
    if stat.uid() != uid || stat.mode() & 0o7777 != 0o700 {
        return Err(INVALID);
    }
    identities.push((stat.dev(), stat.ino()));
    Ok((dir, identities))
}

fn valid_entry(stat: &FileStat, uid: u32, parent_dev: u64) -> bool {
    SFlag::from_bits_truncate(stat.st_mode) == SFlag::S_IFREG
        && stat.st_uid == uid
        && stat.st_mode & 0o7777 == 0o600
        && stat.st_nlink == 1
        && stat.st_dev == parent_dev
}

fn verify(file: &File, before: &FileStat, uid: u32) -> Result<()> {
    let stat = file.metadata().map_err(|_| INVALID)?;
    if !stat.is_file()
        || stat.uid() != uid
        || stat.mode() & 0o7777 != 0o600
        || stat.nlink() != 1
        || (stat.dev(), stat.ino()) != (before.st_dev, before.st_ino)
        || stat.len() != PASSWORD_BYTES as u64
        || before.st_size != PASSWORD_BYTES as _
    {
        return Err(INVALID);
    }
    Ok(())
}

pub(super) fn load(path: &Path, aof: Option<&Path>) -> Result<Credential> {
    absolute(path)?;
    // Path::file_name normalizes trailing separators and dots. The supplied
    // path must actually name a regular file, so reject directory suffixes.
    use std::os::unix::ffi::OsStrExt;
    let raw = path.as_os_str().as_bytes();
    if raw.ends_with(b"/") || raw.ends_with(b"/.") {
        return Err(INVALID);
    }
    let name = path.file_name().ok_or(INVALID)?;
    let (dir, parents) = walk(path.parent().ok_or(INVALID)?)?;
    if let Some(aof) = aof {
        let (_aof_dir, aof_parents) = walk(aof)?;
        if parents.contains(aof_parents.last().ok_or(INVALID)?)
            || aof_parents.contains(parents.last().ok_or(INVALID)?)
        {
            return Err(INVALID);
        }
    }

    let before = fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| INVALID)?;
    let uid = geteuid().as_raw();
    if !valid_entry(&before, uid, dir.metadata().map_err(|_| INVALID)?.dev()) {
        return Err(INVALID);
    }
    let flags = OFlag::O_RDONLY
        | OFlag::O_NOFOLLOW
        | OFlag::O_CLOEXEC
        | OFlag::O_NONBLOCK
        | OFlag::O_NOCTTY;
    let mut file = File::from(openat(&dir, name, flags, Mode::empty()).map_err(|_| INVALID)?);
    verify(&file, &before, uid)?;
    let credential = read_credential(&mut file)?;
    verify(&file, &before, uid)?;
    let after = fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| INVALID)?;
    if (
        after.st_dev,
        after.st_ino,
        after.st_size,
        after.st_mode,
        after.st_uid,
        after.st_nlink,
    ) != (
        before.st_dev,
        before.st_ino,
        before.st_size,
        before.st_mode,
        before.st_uid,
        before.st_nlink,
    ) {
        return Err(INVALID);
    }
    // Close the credential descriptor before returning the serving policy.
    nix::unistd::close(file).map_err(|_| INVALID)?;
    Ok(credential)
}

fn read_credential(mut reader: impl Read) -> Result<Credential> {
    let mut scratch = [0; PASSWORD_BYTES + 1];
    let mut size = 0;
    while size < scratch.len() {
        match reader.read(&mut scratch[size..]) {
            Ok(0) => break,
            Ok(n) => size += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(INVALID),
        }
    }
    if size != PASSWORD_BYTES
        || !scratch[..PASSWORD_BYTES]
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(INVALID);
    }
    let mut secret = [0; PASSWORD_BYTES];
    secret.copy_from_slice(&scratch[..PASSWORD_BYTES]);
    Ok(Credential(secret))
}

#[cfg(test)]
mod tests;
