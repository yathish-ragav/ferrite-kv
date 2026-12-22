"""Benign fixture for the proposed hosted-runner systemd sandbox."""
import errno
import os
from pathlib import Path
import signal
import socket
import sys
import time

root = Path("/campaign")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def check_boundary(unit, host_net, host_mnt):
    cgroup = next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                  if line.startswith("0::"))
    group = Path("/sys/fs/cgroup") / cgroup.lstrip("/")
    require(Path(cgroup).name == unit, "wrong cgroup")
    for name, value in {"memory.max": "536870912", "memory.swap.max": "0", "pids.max": "16"}.items():
        require((group / name).read_text().strip() == value, f"wrong {name}")
        print(f"{name}={value}", flush=True)
    require(str(os.getpid()) in (group / "cgroup.procs").read_text().split(), "missing membership")
    print(f"cgroup={cgroup}", flush=True)
    require(os.getuid() == 65534, "unexpected privileged identity")
    status = dict(line.split(":", 1) for line in Path("/proc/self/status").read_text().splitlines())
    require(status["NoNewPrivs"].strip() == "1", "no-new-privileges missing")
    for capability_set in ("CapEff", "CapPrm", "CapBnd"):
        require(int(status[capability_set].strip(), 16) == 0, f"unexpected {capability_set}")
    require(os.readlink("/proc/self/ns/net") != host_net, "host networking visible")
    require(os.readlink("/proc/self/ns/mnt") != host_mnt, "host mount namespace visible")
    require(all(name == "lo" for _, name in socket.if_nameindex()), "external network interface visible")
    for path in ("/home", "/root", "/run/user"):
        for permission in (os.R_OK, os.W_OK, os.X_OK):
            require(not os.access(path, permission), f"home path accessible: {path}")
        try:
            with os.scandir(path):
                pass
        except (PermissionError, FileNotFoundError):
            print(f"home path inaccessible: {path}", flush=True)
        else:
            raise RuntimeError(f"home directory readable: {path}")

    for path in ("/var/lib/postgresql", "/var/lib/mysql", "/run/docker.sock"):
        require(not Path(path).exists(), f"unexpected host path {path}")
    for path in ("/", "/usr", "/probe.py", "/sys/fs/cgroup"):
        require(os.statvfs(path).f_flag & os.ST_RDONLY, f"writable input {path}")
    require(not os.access("/dev/shm", os.W_OK), "writable unbounded shared memory")
    space = os.statvfs(root)
    require(space.f_blocks * space.f_frsize == 64 * 1024 * 1024, "wrong byte cap")
    require(space.f_files == 4096, "wrong inode cap")
    require(space.f_flag & os.ST_NODEV and space.f_flag & os.ST_NOSUID and space.f_flag & os.ST_NOEXEC,
            "campaign mount flags missing")
    mount_line = next(line for line in Path("/proc/self/mountinfo").read_text().splitlines()
                      if line.split()[4] == "/campaign")
    optional = mount_line.split(" - ", 1)[0].split()[6:]
    require(not any(field.startswith(("shared:", "master:")) for field in optional),
            "campaign mount propagation is not private")
    require(root.stat().st_uid == os.getuid() and root.stat().st_mode & 0o777 == 0o700,
            "campaign mount owner/mode mismatch")
    require(set(os.environ) <= {"PATH", "LANG", "LC_CTYPE", "HOME", "TMPDIR"}, "unexpected environment")
    print("sandbox checks passed", flush=True)

    return {"cgroup": cgroup, "pid": os.getpid(), "memory.max": 536870912,
            "memory.swap.max": 0, "pids.max": 16, "memory.events": (group / "memory.events").read_text()}


def exhaust(data, limit):
    paths = []
    try:
        for index in range(limit):
            path = root / f"quota-{index}"
            paths.append(path)
            try:
                with path.open("xb") as output:
                    output.write(data)
            except OSError as error:
                require(error.errno == errno.ENOSPC, f"unexpected quota error: {error}")
                return index
        raise RuntimeError("quota was not enforced")
    finally:
        for path in paths:
            path.unlink(missing_ok=True)


if __name__ == "__main__":
    mode, unit, host_net, host_mnt = sys.argv[1:]
    check_boundary(unit, host_net, host_mnt)
    if mode == "quotas":
        (root / "retained").write_bytes(b"synthetic fixture\n")
        require(0 < exhaust(b"x" * 65536, 1025) <= 1024, "byte cap failed")
        require(0 < exhaust(b"", 4097) <= 4096, "inode cap failed")
        print("quota checks passed", flush=True)
    elif mode == "oom":
        # Fault only the temporary service cgroup, touching each allocated page.
        blocks = []
        for _ in range(600):
            block = bytearray(1024 * 1024)
            block[::4096] = b"x" * 256
            blocks.append(block)
        raise RuntimeError("memory ceiling was not enforced")
    elif mode == "timeout":
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        os.fork()
        time.sleep(100)
        raise RuntimeError("service deadline was not enforced")
    else:
        raise RuntimeError("unknown fixture mode")
