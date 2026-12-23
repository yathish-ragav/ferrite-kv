"""Private AOF lifecycle and exact recovery verification."""
from pathlib import Path
import signal
import subprocess

from persistence_workload import (
    AOF_LIMIT,
    budget,
    verify_values,
)
from secondary_workloads import connect

POLICIES = ("disabled", "never", "everysec", "always")


def persistence_env(base, policy, directory, reopen=False):
    if policy not in POLICIES:
        raise ValueError("unknown persistence policy")

    env = dict(base)

    for name in tuple(env):
        if name.startswith("FERRITE_AOF_"):
            del env[name]

    if policy == "disabled":
        if reopen:
            raise ValueError("memory-only server cannot reopen AOF")
        return env

    directory = Path(directory).resolve(strict=True)

    if not directory.is_dir():
        raise ValueError("AOF directory is not a directory")

    if directory.stat().st_mode & 0o777 != 0o700:
        raise ValueError("AOF directory must have mode 0700")

    if reopen:
        for name in ("data.aof", "data.meta"):
            file = directory / name
            if file.is_symlink() or not file.is_file():
                raise RuntimeError("missing or unsafe persistence file")
    elif any(directory.iterdir()):
        raise RuntimeError("initialization requires an empty directory")

    env.update(
        FERRITE_AOF_MODE="reopen" if reopen else "initialize",
        FERRITE_AOF_DIR=str(directory),
        FERRITE_AOF_POLICY=policy,
    )

    return env


def graceful_shutdown(proc, timeout=15):
    if proc.poll() is not None:
        raise RuntimeError("server exited before shutdown")

    proc.send_signal(signal.SIGTERM)

    try:
        code = proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        proc.kill()
        proc.wait(timeout=5)
        raise RuntimeError("graceful shutdown timed out") from exc

    if code != 0:
        raise RuntimeError(f"server shutdown failed: {code}")


def check_aof(directory, acknowledged_writes):
    path = Path(directory) / "data.aof"

    if path.is_symlink() or not path.is_file():
        raise RuntimeError("missing or unsafe AOF")

    size = path.stat().st_size
    bound = budget(acknowledged_writes)

    if not 24 <= size <= min(bound, AOF_LIMIT):
        raise RuntimeError(
            f"AOF size outside permitted bounds: {size}"
        )

    return size


def verify_recovery(port, clients, counts):
    with connect(port) as client:
        verify_values(client, clients, counts)
