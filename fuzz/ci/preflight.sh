#!/usr/bin/env bash
# Benign resource qualification on the approved hosted VM only.
set -euo pipefail
umask 077
: "${M7C_STAGE:?}"
test "$RUNNER_ENVIRONMENT" = github-hosted
test "$(stat -fc %T /sys/fs/cgroup)" = cgroup2fs
grep -qw memory /sys/fs/cgroup/cgroup.controllers
grep -qw pids /sys/fs/cgroup/cgroup.controllers
sudo -n true
work="$M7C_STAGE/host-probe"
evidence="$M7C_STAGE/evidence"
mkdir "$work"
{
    printf 'image=%s version=%s\n' "${ImageOS:-unknown}" "${ImageVersion:-unknown}"
    uname -a
    cat /etc/os-release
    systemd --version
    /usr/bin/g++-13 --version
    ld --version
    cat /sys/fs/cgroup/cgroup.controllers
    printf 'memory and disk\n'
    free -b
    df -B1 "$work"
} > "$evidence/host.txt"
test -x /usr/bin/g++-13
/usr/bin/g++-13 -std=c++17 -dM -E -x c++ /dev/null | awk '$2 == "__cplusplus" { found = ($3 + 0 >= 201703) } END { exit !found }'

# Only the synthetic probe mount is writable. The root contains no checkout,
# user home, runner sockets, credentials or database directories.
jail="$work/root"
mount_dir="$work/campaign"
mkdir -m 755 "$jail" "$mount_dir"
mkdir -m 755 "$jail"/{usr,etc,var,run,dev,sys,proc,tmp,campaign}
mkdir -m 755 "$jail/home" "$jail/root" "$jail/run/user"
ln -s usr/bin "$jail/bin"
ln -s usr/lib "$jail/lib"
ln -s usr/lib64 "$jail/lib64"
cp "$GITHUB_WORKSPACE/fuzz/ci/probe.py" "$jail/probe.py"
chmod 444 "$jail/probe.py"
uid=$(id -u nobody)
gid=$(id -g nobody)
# Reserve this existing unprivileged identity for the disposable fixture.
# Refuse to share it with a service that might expose host files via procfs.
ps -eo ruid=,uid= | awk -v uid="$uid" '$1 == uid || $2 == uid { used=1 } END { exit used }'
unit=''
cleanup() {
    if [[ -n "$unit" ]]; then sudo -n systemctl stop "$unit" || true; fi
    if mountpoint -q "$mount_dir"; then sudo -n umount "$mount_dir"; fi
}
trap cleanup EXIT
sudo -n mount -t tmpfs -o "size=64m,nr_inodes=4096,mode=0700,uid=$uid,gid=$gid,nodev,nosuid,noexec" tmpfs "$mount_dir"
sudo -n mount --make-private "$mount_dir"
findmnt -n -o TARGET,FSTYPE,PROPAGATION,OPTIONS --mountpoint "$mount_dir" > "$evidence/mount.txt"
test "$(findmnt -n -o PROPAGATION --mountpoint "$mount_dir")" = private
host_net=$(readlink /proc/self/ns/net)
host_mnt=$(readlink /proc/self/ns/mnt)

run_probe() {
    local mode=$1 rc=0
    ps -eo ruid=,uid= | awk -v uid="$uid" '$1 == uid || $2 == uid { used=1 } END { exit used }'
    unit="ferrite-m7c-probe-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}-${mode}.service"
    # The system service owns the cgroup and the read-only root namespace.
    # 88+2 bounds the caller even if the independent unit deadline fails.
    timeout --kill-after=2s 88s sudo -n systemd-run --quiet --wait --pipe \
        --unit="$unit" --service-type=exec \
        --property="User=$uid" --property="Group=$gid" \
        --property="RootDirectory=$jail" --property=MountAPIVFS=yes \
        --property="BindReadOnlyPaths=/usr:/usr /sys/fs/cgroup:/sys/fs/cgroup" \
        --property="BindPaths=$mount_dir:/campaign" \
        --property=ProtectSystem=strict --property=ProtectHome=yes --property=ReadWritePaths=+/campaign \
        --property=PrivateNetwork=yes --property=PrivateIPC=yes --property=PrivateMounts=yes --property=MountFlags=private \
        --property=PrivateDevices=yes --property=ProtectProc=invisible \
        --property=ProtectControlGroups=yes --property=ProtectKernelTunables=yes \
        --property=NoNewPrivileges=yes --property=CapabilityBoundingSet= \
        --property=RestrictNamespaces=yes --property=RestrictSUIDSGID=yes \
        --property=InaccessiblePaths=-+/dev/shm --property=LimitCORE=0 --property=LimitFSIZE=65536 --property=UMask=0077 \
        --property=MemoryMax=536870912 --property=MemorySwapMax=0 --property=TasksMax=16 \
        --property=RuntimeMaxSec=83s --property=TimeoutStopSec=4s \
        --property=KillMode=control-group --property=OOMPolicy=kill \
        /usr/bin/env -i PATH=/usr/bin:/bin LANG=C HOME=/campaign TMPDIR=/campaign \
        /usr/bin/python3 /probe.py "$mode" "$unit" "$host_net" "$host_mnt" \
        > "$evidence/probe-$mode.log" 2>&1 || rc=$?
    printf '%s\n' "$rc" > "$evidence/probe-$mode.exit"
    if [[ "$mode" = quotas ]]; then
        test "$rc" -eq 0
        grep -Fx 'quota checks passed' "$evidence/probe-$mode.log"
    else
        test "$rc" -ne 0
        test "$rc" -ne 124
        result=$(sudo -n systemctl show "$unit" -p Result --value)
        printf '%s\n' "$result" > "$evidence/probe-$mode.result"
        if [[ "$mode" = oom ]]; then test "$result" = oom-kill; else test "$result" = timeout; fi
    fi
    # The actual cgroup path is recorded by the fixture before it proceeds.
    group=$(sed -n 's/^cgroup=//p' "$evidence/probe-$mode.log")
    test -n "$group"
    if [[ -e "/sys/fs/cgroup$group/cgroup.events" ]]; then
        grep -qx 'populated 0' "/sys/fs/cgroup$group/cgroup.events"
    fi
    if [[ "$(sudo -n systemctl show "$unit" -p LoadState --value)" = loaded ]]; then
        sudo -n systemctl stop "$unit"
    fi
    unit=''
}
run_probe quotas
run_probe oom
run_probe timeout
# Probe retention after process cleanup; no generated corpus is uploaded.
sudo -n sha256sum "$mount_dir/retained" > "$evidence/retained.sha256"
printf 'synthetic fixture\n' | sha256sum | cut -d ' ' -f 1 | grep -Fx "$(cut -d ' ' -f 1 "$evidence/retained.sha256")"
