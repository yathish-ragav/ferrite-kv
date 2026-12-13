"""Record source, executable, build recipe and runtime identity."""

import hashlib
import os
from pathlib import Path
import platform
import stat
import subprocess

from . import DRIVER_SCHEMA, RESULTS_SCHEMA
from .configuration import Invalid, identity, require

BUILD_COMMANDS = [
    ["cargo", "build", "--locked", "--offline", "--release"],
    ["cargo", "build", "--locked", "--offline", "--release", "--example", "exp002"],
]
BUILD_ENVIRONMENT = ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET", "RUSTFLAGS", "RUSTC",
                     "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_ENCODED_RUSTFLAGS",
                     "RUSTUP_TOOLCHAIN", "CC", "CFLAGS", "LDFLAGS")
INHERITED_RUNTIME = ("HOME", "PATH", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "TZ")


def stream_hash(stream):
    digest = hashlib.sha256()
    for chunk in iter(lambda: stream.read(1024 * 1024), b""):
        digest.update(chunk)
    return digest.hexdigest()


def sha256(path):
    with path.open("rb") as stream:
        return stream_hash(stream)


def command(*args):
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    env["GIT_OPTIONAL_LOCKS"] = "0"
    return subprocess.check_output(args, stderr=subprocess.DEVNULL, timeout=10, env=env)


def git(root, *args):
    return command("git", "-C", root, *args)


def source(root, production=False):
    root = root.resolve(strict=True)
    reported = Path(os.fsdecode(git(root, "rev-parse", "--show-toplevel").rstrip(b"\n")))
    require(reported == root, "unexpected Git repository root")
    revision = git(root, "rev-parse", "HEAD").decode().strip()
    branch = git(root, "rev-parse", "--abbrev-ref", "HEAD").decode().strip()
    upstream = git(root, "rev-parse", "@{upstream}").decode().strip()
    ahead, behind = map(int, git(root, "rev-list", "--left-right", "--count",
                                "HEAD...@{upstream}").split())
    status = git(root, "status", "--porcelain=v1", "-z", "--untracked-files=all", "--no-renames")
    require(not production or not status, "production requires a clean committed source tree")
    changes = []
    for entry in status.split(b"\0")[:-1]:
        relative = os.fsdecode(entry[3:])
        path = root / relative
        if path.is_symlink():
            kind, digest = "symlink", hashlib.sha256(os.fsencode(os.readlink(path))).hexdigest()
        elif path.is_file():
            kind, digest = "regular", sha256(path)
        elif not path.exists():
            kind, digest = "missing", None
        else:
            raise Invalid("unsupported working-tree entry type")
        changes.append({"status": entry[:2].decode("ascii"), "path": relative,
                        "type": kind, "sha256": digest})
    index = git(root, "diff", "--cached", "--raw", "--no-abbrev", "--no-renames", "-z", "HEAD")
    return {
        "root": str(root), "revision": revision, "branch": branch, "upstream_revision": upstream,
        "ahead": ahead, "behind": behind, "clean": not status, "changes": changes,
        "staged_diff_identity_sha256": hashlib.sha256(index).hexdigest(),
        "lockfile_sha256": sha256(root / "Cargo.lock"),
    }


def executable(path):
    resolved = Path(path).resolve(strict=True)
    with resolved.open("rb") as stream:
        before = os.fstat(stream.fileno())
        require(stat.S_ISREG(before.st_mode) and os.access(resolved, os.X_OK),
                "executable must be an executable regular file")
        digest = stream_hash(stream)
        after = resolved.stat()
        require(all(getattr(before, name) == getattr(after, name) for name in
                    ("st_dev", "st_ino", "st_size", "st_mtime_ns", "st_ctime_ns")),
                "executable changed while hashing")
    return {"path": str(resolved), "sha256": digest, "size_bytes": before.st_size,
            "device": before.st_dev, "inode": before.st_ino}


def verify_executables(record):
    for role, expected in record.items():
        try:
            actual = executable(expected["path"])
        except (Invalid, OSError, KeyError, TypeError) as error:
            raise Invalid(f"{role} executable identity unavailable") from error
        require(actual == expected, f"{role} executable identity changed")


def runtime_settings(shards, workers):
    return {
        "FERRITE_BIND_ADDR": "127.0.0.1:0",
        "FERRITE_SHARD_COUNT": str(shards),
        "TOKIO_WORKER_THREADS": str(workers),
        "RUST_LOG": "info",
        "NO_COLOR": "1",
    }


def base_environment():
    return {name: os.environ[name] for name in INHERITED_RUNTIME if name in os.environ}


def environment_digests(keys, environment):
    return {name: (hashlib.sha256(os.fsencode(environment[name])).hexdigest()
                   if name in environment else None) for name in keys}


def capture(root, server, driver, config, schedule):
    paths = {"server": executable(server), "driver": executable(driver)}
    require(paths["server"]["sha256"] != paths["driver"]["sha256"],
            "server and driver must be distinct executables")
    return {
        "source": source(root, production=config["campaign_mode"] != "smoke"),
        "executables": paths,
        "build": {
            "procedure": BUILD_COMMANDS, "evidence_kind": "recorded-recipe",
            "rustc": command("rustc", "--version", "--verbose").decode().strip(),
            "cargo": command("cargo", "--version", "--verbose").decode().strip(),
            "environment_sha256": environment_digests(BUILD_ENVIRONMENT, os.environ),
            "target_directory": os.environ.get("CARGO_TARGET_DIR"),
        },
        "python": platform.python_version(),
        "runtime_environment_sha256": environment_digests(INHERITED_RUNTIME, base_environment()),
        "configuration_sha256": identity(config), "schedule_sha256": identity(schedule),
        "supervisor_schema": RESULTS_SCHEMA, "driver_schema": DRIVER_SCHEMA,
    }
