#!/usr/bin/env bash
# Same supervisor path and service as the future campaign, with synthetic executable only.
set -euo pipefail
umask 077
: "${M7C_STAGE:?}"
test "$RUNNER_ENVIRONMENT" = github-hosted
uid=$(id -u nobody)
gid=$(id -g nobody)
fixture="$M7C_STAGE/supervisor-fixture"
install -m 500 "$GITHUB_WORKSPACE/fuzz/ci/supervisor-fixture.py" "$fixture"
for mode in success byte-quota inode-quota log progress oom timeout; do
    work="$M7C_STAGE/supervisor-$mode"
    mkdir "$work" "$work/campaign" "$work/report"
    mount_dir="$work/campaign"
    report="$work/report"
    sudo -n chown root:root "$report"
    sudo -n mount -t tmpfs -o "size=64m,nr_inodes=4096,mode=0700,uid=$uid,gid=$gid,nodev,nosuid,noexec" tmpfs "$mount_dir"
    sudo -n mount --make-private "$mount_dir"
    sudo -n mkdir -m 700 "$mount_dir/corpus" "$mount_dir/artifacts"
    sudo -n chown "$uid:$gid" "$mount_dir/corpus" "$mount_dir/artifacts"
    printf '%s' "$mode" | sudo -n tee "$mount_dir/corpus/mode" > /dev/null
    sudo -n chown "$uid:$gid" "$mount_dir/corpus/mode"
    rc=0
    sudo -n env RUNNER_ENVIRONMENT=github-hosted /usr/bin/python3 -B "$GITHUB_WORKSPACE/fuzz/run_campaign.py" \
        "$mount_dir" "$fixture" "$report" > "$M7C_STAGE/evidence/supervisor-$mode-parent.log" 2>&1 || rc=$?
    printf '%s\n' "$rc" > "$M7C_STAGE/evidence/supervisor-$mode.exit"
    # Only bounded synthetic logs and inventory/identity metadata are exported.
    # Preserve the mount if validation or retention failed unexpectedly.
    for name in launch.json before.json stdout.log stderr.log stderr.log.gz campaign.json; do
        if sudo -n test -f "$report/$name"; then
            sudo -n cat "$report/$name" > "$M7C_STAGE/evidence/supervisor-$mode-$name"
        fi
    done
    sudo -n /usr/bin/python3 -B - "$report" "$mode" "$rc" <<'PY'
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from fuzz.ci.diagnostic_capture import stderr_lines

report, mode, rc = Path(sys.argv[1]), sys.argv[2], int(sys.argv[3])
result = json.loads((report / "campaign.json").read_text())
assert result["cgroup_empty"] and result["elapsed_seconds"] < 90 and not result["deadline_hit"]
assert result["service"]["cgroup"] == "/system.slice/" + result["unit"]
assert result["service"]["uid"] == 65534
group = Path("/sys/fs/cgroup") / result["service"]["cgroup"].lstrip("/")
if (group / "cgroup.events").exists():
    assert "populated 0" in (group / "cgroup.events").read_text().splitlines()
identities = subprocess.run(["ps", "-eo", "ruid=,uid="], check=True, capture_output=True,
                            text=True, timeout=2).stdout.split()
assert "65534" not in identities
assert result["before"]["files"][0]["path"] == "corpus/mode"
assert (report / "retained/corpus/mode").read_text() == mode
assert (report / "retained/artifacts/retained").read_bytes() == b"synthetic supervisor fixture\n"
for row in result["after"]["files"]:
    assert hashlib.sha256((report / "retained" / row["path"]).read_bytes()).hexdigest() == row["sha256"]
if mode == "progress":
    assert (report / "stdout.log").stat().st_size <= 65536
    assert (report / "stderr.log.gz").stat().st_size <= 65536
else:
    for name in ("stdout", "stderr"):
        assert (report / f"{name}.log").stat().st_size <= 65536
if mode == "progress":
    assert rc == 0 and result["returncode"] == 0 and not result["truncated"] and not result["quota_low"]
    assert result["stderr"]["file"] == "stderr.log.gz" and result["stderr"]["bytes"] > 65536
    lines = stderr_lines(report, result["stderr"])
    for index in range(1000):
        expected = (f"#{index + 1}\tNEW    cov: 10 ft: 20 corp: 1/8b lim: 8 "
                    "exec/s: 100 rss: 10Mb L: 8/8 MS: 1 ChangeByte-\n").encode()
        assert next(lines) == expected
    assert next(lines) == b"#1000\tDONE   cov: 10 ft: 20\n"
    assert next(lines) == b"BENIGN FIXTURE DONE\n"
    assert next(lines, None) is None
    assert not (report / "stderr.log").exists()
elif mode == "success":
    assert rc == 0 and result["returncode"] == 0 and not result["truncated"] and not result["quota_low"]
else:
    assert rc != 0
    if mode == "timeout":
        assert result["service_result"] == "timeout" and result["returncode"] != 0
        assert result["terminated"] and not result["killed"]
        assert result["elapsed_seconds"] >= 83
    elif mode == "oom":
        assert result["service_result"] == "oom-kill" and result["returncode"] != 0
    elif mode in ("byte-quota", "inode-quota"):
        assert result["returncode"] == 0
        assert result["quota_low"] and b"No space left on device" in (report / "stderr.log").read_bytes()
    elif mode == "log":
        assert result["returncode"] == 0
        assert result["truncated"] == ["stderr", "stdout"]
        assert all((report / f"{name}.log").stat().st_size == 65536 for name in ("stdout", "stderr"))
PY
    sudo -n umount "$mount_dir"
done
