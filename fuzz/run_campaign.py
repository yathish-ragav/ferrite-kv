#!/usr/bin/env python3
"""Direct libFuzzer supervisor for the qualified hosted systemd service.

The privileged caller provisions a private tmpfs owned by nobody and a private
evidence directory outside the repository. Each service receives a read-only
root and private namespaces. Real target execution requires separate approval.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import pwd
import resource
import selectors
import shutil
import signal
import stat
import subprocess
import sys
import time
import uuid

MEMORY = 512 * 1024 * 1024
DISK = 64 * 1024 * 1024
FILES = 4096
REPO = Path(__file__).resolve().parent.parent


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def private_directory(path, uid):
    info = path.stat()
    require(path.is_dir() and not path.is_symlink(), f"not a directory: {path}")
    require(info.st_uid == uid and stat.S_IMODE(info.st_mode) == 0o700,
            f"directory must have the required owner and mode 0700: {path}")
    require(not path.resolve().is_relative_to(REPO), "campaign data belongs outside the repository")


def check_mount(root, uid):
    private_directory(root, uid)
    require(os.path.ismount(root), "campaign root must be a separate mount")
    mount = subprocess.run(["findmnt", "-n", "-o", "FSTYPE,PROPAGATION", "--mountpoint", str(root)],
                           check=True, capture_output=True, text=True, timeout=2).stdout.split()
    require(mount == ["tmpfs", "private"], "require a private tmpfs mount")
    space = os.statvfs(root)
    require(space.f_blocks * space.f_frsize == DISK, "wrong tmpfs byte cap")
    require(space.f_files == FILES, "wrong tmpfs inode cap")
    require(space.f_flag & os.ST_NODEV and space.f_flag & os.ST_NOSUID and space.f_flag & os.ST_NOEXEC,
            "campaign mount flags missing")
    return {"filesystem_bytes": space.f_blocks * space.f_frsize, "filesystem_inodes": space.f_files}


def inventory(root):
    """Bound the enumeration, reject links and nested mounts, hash file bytes."""
    device = root.stat().st_dev
    files, total, entries = [], 0, 0
    pending = [root]
    while pending:
        directory = pending.pop()
        with os.scandir(directory) as children:
            for entry in children:
                entries += 1
                require(entries <= FILES, "entry cap exceeded")
                info = entry.stat(follow_symlinks=False)
                require(info.st_dev == device, "nested mount encountered")
                path = Path(entry.path)
                if stat.S_ISDIR(info.st_mode):
                    pending.append(path)
                else:
                    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, "unexpected file type/link")
                    require(info.st_size <= 65536, "oversized corpus or artifact")
                    total += info.st_size
                    require(total <= DISK, "logical corpus/artifact byte cap exceeded")
                    data = path.read_bytes()
                    require(len(data) == info.st_size, "file changed during inventory")
                    files.append({"path": str(path.relative_to(root)), "size": info.st_size,
                                  "sha256": hashlib.sha256(data).hexdigest()})
    return {"entries": entries, "bytes": total, "files": sorted(files, key=lambda row: row["path"])}


def signal_group(process, sig):
    try:
        os.killpg(process.pid, sig)
    except ProcessLookupError:
        pass


def digest_file(path):
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(65536), b""):
            digest.update(block)
    return digest.hexdigest()


def target_argv(root, binary):
    return [str(binary), str(root / "corpus"), "-seed=1", "-max_len=65536", "-runs=100000",
            "-max_total_time=60", "-timeout=2", "-rss_limit_mb=512", "-fork=0", "-jobs=0", "-workers=0",
            f"-artifact_prefix={root / 'artifacts'}/"]


def inside_service(unit, host_net, host_mnt, host_ipc):
    # The same kernel and namespace checks used by the qualified host probe.
    from probe import check_boundary

    root, binary = Path("/campaign"), Path("/target")
    scope = check_boundary(unit, host_net, host_mnt)
    require(scope["cgroup"] == f"/system.slice/{unit}", "wrong service cgroup path")
    require(os.readlink("/proc/self/ns/ipc") != host_ipc, "host IPC namespace visible")
    require(resource.getrlimit(resource.RLIMIT_CORE) == (0, 0), "core dumps enabled")
    require(resource.getrlimit(resource.RLIMIT_FSIZE) == (65536, 65536), "wrong file size limit")
    scope["namespaces"] = {name: os.readlink(f"/proc/self/ns/{name}") for name in ("net", "mnt", "ipc")}
    scope["uid"] = os.getuid()
    for path in (binary, Path(__file__)):
        require(os.statvfs(path).f_flag & os.ST_RDONLY, f"writable input: {path}")
    with (root / "service.json").open("x") as output:
        json.dump(scope, output)
    os.chdir(root)
    os.execve(binary, target_argv(root, binary),
              {"PATH": "/usr/bin:/bin", "LANG": "C", "HOME": str(root), "TMPDIR": str(root)})


def service_command(root, binary, jail, unit, uid, gid):
    # Match the independently qualified preflight.sh service properties.
    jail.mkdir(mode=0o755)
    jail.chmod(0o755)
    for path in ("usr", "etc", "var", "run", "dev", "sys", "proc", "tmp", "campaign", "home", "root", "run/user"):
        (jail / path).mkdir(mode=0o755)
        (jail / path).chmod(0o755)
    for path in ("bin", "lib", "lib64"):
        (jail / path).symlink_to(f"usr/{path}")
    for source, name, mode in ((Path(__file__), "run_campaign.py", 0o444),
                               (Path(__file__).parent / "ci/probe.py", "probe.py", 0o444),
                               (binary, "target", 0o555)):
        shutil.copyfile(source, jail / name)
        (jail / name).chmod(mode)
    require(digest_file(jail / "target") == digest_file(binary), "target staging mismatch")
    return ["systemd-run", "--quiet", "--wait", "--pipe", f"--unit={unit}", "--service-type=exec",
            f"--property=User={uid}", f"--property=Group={gid}", "--property=Slice=system.slice",
            f"--property=RootDirectory={jail}", "--property=MountAPIVFS=yes",
            "--property=BindReadOnlyPaths=/usr:/usr /sys/fs/cgroup:/sys/fs/cgroup",
            f"--property=BindPaths={root}:/campaign",
            "--property=ProtectSystem=strict", "--property=ProtectHome=yes", "--property=ReadWritePaths=+/campaign",
            "--property=PrivateNetwork=yes", "--property=PrivateIPC=yes", "--property=PrivateMounts=yes",
            "--property=MountFlags=private", "--property=PrivateDevices=yes", "--property=ProtectProc=invisible",
            "--property=ProtectControlGroups=yes", "--property=ProtectKernelTunables=yes",
            "--property=NoNewPrivileges=yes", "--property=CapabilityBoundingSet=", "--property=RestrictNamespaces=yes",
            "--property=RestrictSUIDSGID=yes", "--property=InaccessiblePaths=-+/dev/shm", "--property=LimitCORE=0",
            "--property=LimitFSIZE=65536", "--property=UMask=0077", f"--property=MemoryMax={MEMORY}",
            "--property=MemorySwapMax=0", "--property=TasksMax=16", "--property=RuntimeMaxSec=83s",
            "--property=TimeoutStopSec=4s", "--property=KillMode=control-group", "--property=OOMPolicy=kill",
            "/usr/bin/env", "-i", "PATH=/usr/bin:/bin", "LANG=C", "HOME=/campaign", "TMPDIR=/campaign",
            "/usr/bin/python3", "-B", "/run_campaign.py", "--inside-service", unit,
            os.readlink("/proc/self/ns/net"), os.readlink("/proc/self/ns/mnt"),
            os.readlink("/proc/self/ns/ipc")]


def populated(group):
    try:
        events = (group / "cgroup.events").read_text().splitlines()
    except FileNotFoundError:
        return False
    require("populated 0" in events or "populated 1" in events, "invalid cgroup.events")
    return "populated 1" in events


def run(root, binary, evidence):
    from ci.diagnostic_capture import LOG, StderrCapture

    require(os.getuid() == 0 and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted",
            "require privileged setup on the approved disposable hosted runner")
    nobody = pwd.getpwnam("nobody")
    require(nobody.pw_uid == 65534, "unexpected fixture identity")
    identities = subprocess.run(["ps", "-eo", "ruid=,uid="], check=True, capture_output=True,
                                text=True, timeout=2).stdout.split()
    require(str(nobody.pw_uid) not in identities, "service identity already in use")
    mount = check_mount(root, nobody.pw_uid)
    private_directory(evidence, 0)
    require(not list(evidence.iterdir()), "evidence directory must be empty")
    require(set(p.name for p in root.iterdir()) == {"corpus", "artifacts"}, "unexpected initial mount contents")
    require((root / "corpus").is_dir() and (root / "artifacts").is_dir(), "expected corpus and artifacts directories")
    require(not list((root / "artifacts").iterdir()), "artifact directory must start empty")
    before = inventory(root)
    require(before["files"], "seed corpus must be populated")
    (evidence / "before.json").write_text(json.dumps(before, indent=2) + "\n")
    unit = f"ferrite-m7c-{uuid.uuid4().hex}.service"
    group = Path("/sys/fs/cgroup/system.slice") / unit
    jail = root.parent / f"{unit}.root"
    command = service_command(root, binary, jail, unit, nobody.pw_uid, nobody.pw_gid)
    (evidence / "launch.json").write_text(json.dumps({"unit": unit, "command": command,
        "binary_sha256": digest_file(binary), "argv": target_argv(Path("/campaign"), Path("/target"))}, indent=2) + "\n")
    stderr = StderrCapture()
    start = time.monotonic()
    process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, start_new_session=True)
    logs = {"stdout": bytearray()}
    truncated = set()
    stopped = killed = deadline_hit = False
    status = None
    signals = []

    def kill_service(sig):
        signals.append(subprocess.Popen(["systemctl", "kill", "--kill-who=all", f"--signal={sig}", unit],
                                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
        if sig == "SIGKILL":
            # Also cancel a pending activation if the launcher stalled.
            signals.append(subprocess.Popen(["systemctl", "stop", "--no-block", unit],
                                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))

    try:
        with selectors.DefaultSelector() as selector:
            selector.register(process.stdout, selectors.EVENT_READ, "stdout")
            selector.register(process.stderr, selectors.EVENT_READ, "stderr")
            while selector.get_map() or process.poll() is None or populated(group):
                elapsed = time.monotonic() - start
                if elapsed >= 90:
                    deadline_hit = True
                    break
                if elapsed >= 88 and not killed:
                    killed = True
                    kill_service("SIGKILL")
                    signal_group(process, signal.SIGKILL)
                elif elapsed >= 84 and not stopped:
                    stopped = True
                    kill_service("SIGTERM")
                for key, _ in selector.select(min(0.1, 90 - elapsed)):
                    data = os.read(key.fd, 4096)
                    if not data:
                        selector.unregister(key.fileobj)
                        continue
                    if key.data == "stderr":
                        stderr.feed(data)
                        continue
                    buffer = logs[key.data]
                    retained = min(len(data), LOG - len(buffer))
                    buffer.extend(data[:retained])
                    if retained < len(data):
                        truncated.add(key.data)
            status = process.poll()
    finally:
        try:
            if process.poll() is None or populated(group):
                killed = True
                kill_service("SIGKILL")
                signal_group(process, signal.SIGKILL)
            status = process.wait(timeout=max(0.001, 90 - (time.monotonic() - start)))
            for helper in signals:
                try:
                    helper.wait(timeout=max(0.001, 90 - (time.monotonic() - start)))
                except subprocess.TimeoutExpired:
                    helper.kill()
                    helper.wait(timeout=0.001)
            while populated(group):
                require(time.monotonic() - start < 90, "service contains surviving processes at deadline")
                time.sleep(0.01)
        finally:
            for name, data in logs.items():
                (evidence / f"{name}.log").write_bytes(data)
            stderr_truncated, stderr_metadata = stderr.finish(evidence)
            if stderr_truncated:
                truncated.add("stderr")
    remaining = 90 - (time.monotonic() - start)
    require(remaining > 0, "service cleanup was not verified by the deadline")
    state = subprocess.run(["systemctl", "show", unit, "-p", "ActiveState", "-p", "ControlGroup", "-p", "Result", "-p", "Job"],
                           check=True, capture_output=True, text=True, timeout=min(2, remaining)).stdout
    properties = dict(line.split("=", 1) for line in state.splitlines() if "=" in line)
    elapsed = time.monotonic() - start
    require(elapsed < 90 and properties.get("ActiveState") in ("inactive", "failed")
            and properties.get("ControlGroup", "") in ("", f"/system.slice/{unit}")
            and properties.get("Job", "") in ("", "0")
            and not populated(group), "service cleanup not verified; preserve mount")
    # Retain files before interpreting service records or logs. A malformed
    # inventory or failed copy leaves the original quota mount for review.
    space = os.statvfs(root)
    quota_low = space.f_bavail * space.f_frsize < 65536 or space.f_favail < 1
    after = inventory(root)
    retained_root = evidence / "retained"
    retained_root.mkdir(mode=0o700)
    for row in after["files"]:
        source = root / row["path"]
        dest = retained_root / row["path"]
        dest.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        shutil.copyfile(source, dest)
        require(digest_file(dest) == row["sha256"], "artifact changed during retention")
    service = None
    try:
        service = json.loads((retained_root / "service.json").read_text())
    except (OSError, UnicodeError, ValueError):
        pass
    verified = (isinstance(service, dict) and service.get("cgroup") == f"/system.slice/{unit}"
                and service.get("memory.max") == MEMORY and service.get("memory.swap.max") == 0
                and service.get("pids.max") == 16)
    service_result = properties.get("Result", "")
    result = {"unit": unit, "command": command, "binary_sha256": digest_file(binary),
              "elapsed_seconds": elapsed, "returncode": status, "terminated": stopped, "killed": killed,
              "deadline_hit": deadline_hit, "quota_low": quota_low, "truncated": sorted(truncated),
              "stderr": stderr_metadata,
              "mount": mount, "service": service, "service_result": service_result, "service_state": properties, "cgroup_empty": True,
              "before": before, "after": after}
    (evidence / "campaign.json").write_text(json.dumps(result, indent=2) + "\n")
    require(verified and status == 0 and properties["ActiveState"] == "inactive"
            and service_result in ("", "success") and not stopped and not killed and not deadline_hit and elapsed < 90
            and not quota_low and not truncated and b"DONE" in stderr.markers
            and b"No space left on device" not in stderr.markers,
            "campaign failed/incomplete; inspect retained evidence")


if __name__ == "__main__":
    if len(sys.argv) == 6 and sys.argv[1] == "--inside-service":
        inside_service(*sys.argv[2:])
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("mount", type=Path)
        parser.add_argument("binary", type=Path)
        parser.add_argument("evidence", type=Path)
        args = parser.parse_args()
        binary = args.binary.resolve(strict=True)
        require(binary.is_file() and os.access(binary, os.X_OK), "require an approved built target executable")
        run(args.mount.absolute(), binary, args.evidence.absolute())
