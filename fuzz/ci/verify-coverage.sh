#!/usr/bin/env bash
# Run only the two already qualified protocol targets on the hosted runner.
set -euo pipefail
umask 077
: "${M7C_STAGE:?}"
test "$RUNNER_ENVIRONMENT" = github-hosted
test "$RUNNER_ARCH" = X64
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
recipient="$GITHUB_WORKSPACE/fuzz/ci/retention-recipient.pem"
openssl x509 -in "$recipient" -noout -checkend 0
sha256sum -c "$M7C_STAGE/evidence/executables.sha256"
uid=$(id -u nobody)
gid=$(id -g nobody)
test "$uid" = 65534
printf 'target\tresult\texecutions\tcoverage\tfeatures\n' > "$M7C_STAGE/evidence/coverage-summary.tsv"

for target in decoder_streaming structured_encoder; do
    work="$M7C_STAGE/coverage-$target"
    mkdir "$work" "$work/campaign" "$work/report"
    mount_dir="$work/campaign"
    report="$work/report"
    binary="$M7C_STAGE/harness-target/x86_64-unknown-linux-gnu/release/$target"
    test -x "$binary"
    sudo -n chown root:root "$report"
    sudo -n mount -t tmpfs -o "size=64m,nr_inodes=4096,mode=0700,uid=$uid,gid=$gid,nodev,nosuid,noexec" tmpfs "$mount_dir"
    sudo -n mount --make-private "$mount_dir"
    sudo -n mkdir -m 700 "$mount_dir/corpus" "$mount_dir/artifacts"
    sudo -n chown "$uid:$gid" "$mount_dir/corpus" "$mount_dir/artifacts"
    for seed in "$M7C_STAGE/$target-seeds/"*; do
        test -f "$seed"
        sudo -n install -m 600 -o "$uid" -g "$gid" "$seed" "$mount_dir/corpus/${seed##*/}"
    done
    # Never send raw target output or raw generated inputs to the public workflow log.
    rc=0
    sudo -n env RUNNER_ENVIRONMENT=github-hosted /usr/bin/python3 -B "$GITHUB_WORKSPACE/fuzz/run_campaign.py" \
        "$mount_dir" "$binary" "$report" > "$work/parent.log" 2>&1 || rc=$?
    printf '%s\n' "$rc" > "$work/exit-code.txt"
    # Retain the checked report and original quota mount, including first-failure inputs.
    # Encryption must succeed before a ciphertext archive is eligible for upload.
    encrypted="$M7C_STAGE/evidence/$target-evidence.cms"
    if ! sudo -n tar --one-file-system -czf - -C "$work" report parent.log exit-code.txt campaign 2> "$work/tar-errors.log" \
        | openssl cms -encrypt -binary -stream -aes-256-gcm -outform DER \
            -out "$encrypted.partial" "$recipient" 2> "$work/encrypt-errors.log"; then
        rm -f -- "$encrypted.partial"
        echo "$target encrypted retention failed; verification incomplete."
        exit 1
    fi
    test -s "$encrypted.partial"
    mv "$encrypted.partial" "$encrypted"
    # Emit only reviewed, non-sensitive numerical summary fields.
    summary_rc=0
    sudo -n /usr/bin/python3 - "$report" "$target" "$rc" <<'PY' >> "$M7C_STAGE/evidence/coverage-summary.tsv" || summary_rc=$?
import hashlib
import json
import re
import sys
from pathlib import Path

report, target, rc = Path(sys.argv[1]), sys.argv[2], int(sys.argv[3])
try:
    result = json.loads((report / "campaign.json").read_text())
    assert result["cgroup_empty"], "service cleanup not verified"
    assert result["elapsed_seconds"] < 90
    assert not result["deadline_hit"]
    assert len(result["after"]["files"]) <= 4096
    for row in result["after"]["files"]:
        retained = report / "retained" / row["path"]
        assert hashlib.sha256(retained.read_bytes()).hexdigest() == row["sha256"]
    data = (report / "stderr.log").read_bytes()
    done = re.findall(rb"(?m)^#(\d+)\s+DONE\s+cov:\s*(\d+)\s+ft:\s*(\d+)", data)
    assert rc == 0 and result["returncode"] == 0
    assert result["service_result"] in ("", "success")
    assert not result["quota_low"] and not result["truncated"]
    assert not result["terminated"] and not result["killed"]
    assert len(done) == 1
    count, coverage, features = map(int, done[0])
    assert 0 < count <= 100000 and coverage > 0 and features > 0
    assert not any(row["path"].startswith("artifacts/") for row in result["after"]["files"])
except Exception:
    # Do not print exceptions, paths, target logs, or input bytes.
    print(f"{target}\tfailed-or-incomplete\t-\t-\t-")
    sys.exit(1)
print(f"{target}\tpass\t{count}\t{coverage}\t{features}")
PY
    if [ "$rc" -ne 0 ] || [ "$summary_rc" -ne 0 ]; then
        echo "$target verification failed or incomplete; encrypted evidence retained."
        exit 1
    fi
    sudo -n umount "$mount_dir"
done
cat "$M7C_STAGE/evidence/coverage-summary.tsv"
