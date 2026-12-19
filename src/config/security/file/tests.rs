use super::*;
use std::{
    ffi::OsString,
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::{
        ffi::OsStringExt,
        fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
    },
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Private(PathBuf);

impl Private {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "ferrite-security-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: impl AsRef<Path>, contents: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(contents)
            .unwrap();
        path
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn invalid(path: &Path, aof: Option<&Path>) {
    assert!(matches!(load(path, aof), Err(ConfigError::InvalidSecurity)));
}

#[test]
fn accepts_exact_native_path_and_contents_only() {
    let dir = Private::new();
    let path = dir.file(OsString::from_vec(vec![b'p', 0xff]), &[b'a'; 64]);
    assert!(load(&path, None).unwrap().matches(&[b'a'; 64]));
    for path in [
        Path::new(""),
        Path::new("relative"),
        Path::new("/"),
        Path::new("/a/../b"),
        Path::new("/a\0b"),
    ] {
        invalid(path, None);
    }
    invalid(&dir.0.join("absent"), None);
    for (i, contents) in [
        vec![],
        vec![b'a'; 63],
        vec![b'a'; 65],
        vec![b'a'; 100_000],
        vec![b'A'; 64],
        vec![0; 64],
        [vec![b'a'; 63], vec![b'\n']].concat(),
    ]
    .into_iter()
    .enumerate()
    {
        invalid(&dir.file(format!("bad-{i}"), &contents), None);
    }
}

#[test]
fn rejects_links_special_files_and_unsafe_modes() {
    let dir = Private::new();
    let path = dir.file("password", &[b'a'; 64]);
    let link = dir.0.join("link");
    symlink(&path, &link).unwrap();
    invalid(&link, None);
    let alias = dir.0.join("alias");
    symlink(&dir.0, &alias).unwrap();
    invalid(&alias.join("password"), None);
    let child = dir.0.join("child");
    DirBuilder::new().mode(0o700).create(&child).unwrap();
    let intermediate = dir.0.join("intermediate");
    symlink(&child, &intermediate).unwrap();
    invalid(&intermediate.join("missing"), None);
    let hard = dir.0.join("hard");
    fs::hard_link(&path, &hard).unwrap();
    invalid(&path, None);
    fs::remove_file(hard).unwrap();
    let fifo = dir.0.join("fifo");
    nix::unistd::mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
    invalid(&fifo, None);
    invalid(&child, None);
    invalid(Path::new("/dev/null"), None);

    for mode in [0o400, 0o640, 0o666, 0o4600] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        invalid(&path, None);
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o750)).unwrap();
    invalid(&path, None);
    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).unwrap();

    // A private child under an untrusted writable ancestor is still unsafe.
    let nested = child.join("private");
    DirBuilder::new().mode(0o700).create(&nested).unwrap();
    let nested_file = nested.join("password");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&nested_file)
        .unwrap()
        .write_all(&[b'a'; 64])
        .unwrap();
    fs::set_permissions(&child, fs::Permissions::from_mode(0o777)).unwrap();
    invalid(&nested_file, None);
    fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn rejects_aof_overlap_in_both_directions() {
    let dir = Private::new();
    let path = dir.file("password", &[b'a'; 64]);
    let child = dir.0.join("nested");
    DirBuilder::new().mode(0o700).create(&child).unwrap();
    invalid(&path, Some(&dir.0));
    invalid(&path, Some(&child));
    let nested = dir.file("nested/password", &[b'a'; 64]);
    invalid(&nested, Some(&dir.0));
    let separate = Private::new();
    assert!(load(&path, Some(&separate.0)).is_ok());
    let alias = separate.0.join("alias");
    symlink(&dir.0, &alias).unwrap();
    invalid(&path, Some(&alias));
}

// A reader that supplies one byte per call, with interrupted and failed reads.
struct ShortReads {
    remaining: usize,
    interrupted: bool,
    fail: bool,
    consumed: usize,
}
impl Read for ShortReads {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.interrupted {
            self.interrupted = false;
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.fail && self.consumed == 32 {
            return Err(io::ErrorKind::Other.into());
        }
        if self.remaining == 0 {
            return Ok(0);
        }
        buffer[0] = b'a';
        self.consumed += 1;
        self.remaining -= 1;
        Ok(1)
    }
}

#[test]
fn read_is_bounded_and_retries_only_interruptions() {
    for (length, fail, valid) in [
        (63, false, false),
        (64, false, true),
        (65, false, false),
        (100_000, false, false),
        (64, true, false),
    ] {
        let mut reader = ShortReads {
            remaining: length,
            interrupted: true,
            fail,
            consumed: 0,
        };
        assert_eq!(read_credential(&mut reader).is_ok(), valid);
        assert!(reader.consumed <= 65);
        assert_eq!(reader.consumed, if fail { 32 } else { length.min(65) });
    }
}

#[test]
fn entry_owner_and_opened_identity_must_match() {
    let private = Private::new();
    let path = private.file("password", &[b'a'; 64]);
    let replacement = private.file("replacement", &[b'b'; 64]);
    let (dir, _) = walk(&private.0).unwrap();
    let mut entry = fstatat(&dir, "password", AtFlags::AT_SYMLINK_NOFOLLOW).unwrap();
    let uid = geteuid().as_raw();
    let dev = dir.metadata().unwrap().dev();
    assert!(valid_entry(&entry, uid, dev));
    assert!(verify(&File::open(&path).unwrap(), &entry, uid).is_ok());
    // Exercise the changed-inode case with actual distinct open handles.
    assert!(verify(&File::open(&replacement).unwrap(), &entry, uid).is_err());
    // Unprivileged CI cannot chown to another UID; inject only the owner field.
    entry.st_uid = uid.wrapping_add(1);
    assert!(!valid_entry(&entry, uid, dev));
    assert!(verify(&File::open(path).unwrap(), &entry, uid.wrapping_add(1)).is_err());
}

#[test]
fn external_switch_requires_a_valid_loaded_credential() {
    use crate::config::SecurityPolicy;
    let dir = Private::new();
    let path = dir.file("password", &[b'a'; 64]);
    let policy = SecurityPolicy::from_overrides(
        Some(path.as_os_str()),
        None,
        Some(std::ffi::OsStr::new("1")),
        None,
    )
    .unwrap();
    assert!(policy.required());
    assert!(
        policy
            .validate_endpoint_with("10.0.0.1:6379".parse().unwrap(), |_| Ok(()))
            .is_ok()
    );
    assert!(
        policy
            .validate_endpoint("127.0.0.1:0".parse().unwrap())
            .is_err()
    );
    fs::write(&path, b"invalid").unwrap();
    assert!(
        SecurityPolicy::from_overrides(
            Some(path.as_os_str()),
            None,
            Some(std::ffi::OsStr::new("1")),
            None
        )
        .is_err()
    );
}
