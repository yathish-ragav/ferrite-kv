"""Supervised persistence characterization with exact restart verification."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

from campaign import admission
from supervisor import (
    sample, guard, qualification_guard, cooldown,
    affinity_preflight, launch_args, verify_affinity,
    process_sample, SERVER_CPUS, DRIVER_CPUS,
)
from secondary_runner import stop
from persistence_lifecycle import (
    POLICIES, persistence_env, check_aof, verify_recovery,
)
from persistence_workload import budget, AOF_LIMIT


def run(root, out, policy, clients, seconds):
    if policy not in POLICIES:
        raise ValueError("invalid policy")
    if clients not in (1, 16) or seconds not in (1, 5):
        raise ValueError("invalid trial configuration")

    affinity_preflight()

    if root.stat().st_dev != out.parent.stat().st_dev:
        raise RuntimeError("evidence must share repository filesystem")

    binary = root / "target/release/ferrite-kv"
    if not binary.is_file():
        raise RuntimeError("release binary missing")

    out.mkdir(mode=0o700)
    directory = out / "aof"
    directory.mkdir(mode=0o700)

    server = driver = None
    persistent = policy != "disabled"
    identities = {}

    base_env = dict(
        PATH=os.environ["PATH"],
        HOME=os.environ["HOME"],
        FERRITE_BIND_ADDR="127.0.0.1:0",
        FERRITE_SHARD_COUNT="16",
        TOKIO_WORKER_THREADS="4",
        RUST_LOG="info",
        NO_COLOR="1",
    )

    try:
        baseline = sample(root)
        guard(baseline)
        qualification_guard(baseline, baseline)
        admission(root, baseline, out / "admission.jsonl")

        previous = sample(root)
        guard(previous, baseline)
        qualification_guard(previous, previous)

        with (out / "resources.jsonl").open("x") as resources:

            def observe(stage, allow_server_exit=False):
                nonlocal previous
                current = sample(root)
                current["stage"] = stage
                current["processes"] = {}

                for name, proc, mask in (
                    ("server", server, SERVER_CPUS),
                    ("driver", driver, DRIVER_CPUS),
                ):
                    if proc is None:
                        continue

                    if proc.poll() is not None:
                        if name == "server" and not allow_server_exit:
                            raise RuntimeError("unexpected server exit")
                        continue

                    p = process_sample(proc.pid)

                    if p["state"] in ("Z", "X"):
                        if proc.poll() is not None:
                            if name != "server" or allow_server_exit:
                                continue
                        raise RuntimeError("unexpected process state")

                    p["affinity"] = verify_affinity(proc.pid, mask)

                    identity = (name, proc.pid)
                    if identities.setdefault(
                        identity, p["start_ticks"]
                    ) != p["start_ticks"]:
                        raise RuntimeError("process identity changed")

                    current["processes"][name] = p

                aof = directory / "data.aof"
                if aof.exists():
                    size = aof.stat().st_size
                    current["aof_bytes"] = size
                    if size > AOF_LIMIT:
                        raise RuntimeError("AOF ceiling exceeded")

                resources.write(json.dumps(current) + "\n")
                resources.flush()

                guard(current, baseline)
                qualification_guard(current, previous)
                previous = current

            def launch_server(reopen=False):
                nonlocal server

                stage = "recovery" if reopen else "startup"
                log_path = out / (
                    "recovery.log" if reopen else "server.log"
                )

                env = persistence_env(
                    base_env, policy, directory, reopen
                )

                started = time.monotonic()

                with log_path.open("x") as log:
                    server = subprocess.Popen(
                        launch_args([binary], SERVER_CPUS),
                        cwd=out,
                        env=env,
                        stdout=log,
                        stderr=log,
                    )

                deadline = started + (90 if reopen else 10)

                while True:
                    if server.poll() is not None:
                        raise RuntimeError(stage + " failed")

                    text = log_path.read_text()
                    match = re.search(
                        r"TCP listener bound.*address=127\.0\.0\.1:(\d+)",
                        text,
                    )

                    if match and re.search(
                        r"\bstorage_shards=16\b", text
                    ):
                        observe(stage)
                        return int(match[1]), time.monotonic() - started

                    if time.monotonic() >= deadline:
                        raise RuntimeError(stage + " timeout")

                    time.sleep(0.1)

                    if time.monotonic() - previous["time"] >= 0.5:
                        observe(stage)

            def run_driver(args, name):
                nonlocal driver

                with (out / (name + ".json")).open("x") as raw, \
                     (out / (name + ".stderr")).open("x") as err:

                    driver = subprocess.Popen(
                        launch_args(
                            [sys.executable, "-B", *args],
                            DRIVER_CPUS,
                        ),
                        stdout=raw,
                        stderr=err,
                    )

                    deadline = time.monotonic() + 300

                    while True:
                        observe(name)

                        if driver.poll() is not None:
                            break

                        if time.monotonic() >= deadline:
                            raise RuntimeError(name + " timeout")

                        time.sleep(0.5)

                    if driver.returncode != 0:
                        raise RuntimeError(name + " failed")

                driver = None
                return json.loads(
                    (out / (name + ".json")).read_text()
                )

            def shutdown():
                nonlocal server

                if server.poll() is not None:
                    raise RuntimeError("server exited before shutdown")

                started = time.monotonic()
                server.terminate()

                while server.poll() is None:
                    observe("shutdown", allow_server_exit=True)

                    if time.monotonic() - started >= 15:
                        raise RuntimeError("graceful shutdown timeout")

                    time.sleep(0.1)

                if server.returncode != 0:
                    raise RuntimeError("graceful shutdown failed")

                server = None
                observe("shutdown-complete")
                return time.monotonic() - started

            port, startup_seconds = launch_server()

            result = run_driver(
                [
                    Path(__file__).with_name("persistence_driver.py"),
                    "--port", str(port),
                    "--clients", str(clients),
                    "--seconds", str(seconds),
                    "--fresh-private-server",
                ],
                "driver",
            )

            if result.get("status") != "pass":
                raise RuntimeError("measurement did not pass")

            if result.get("kind") != "persistence-python-descriptive":
                raise RuntimeError("unexpected measurement kind")

            data = result["result"]

            if data["clients"] != clients or data["seconds"] != seconds:
                raise RuntimeError("measurement configuration mismatch")

            counts = data["worker_counts"]

            if len(counts) != clients:
                raise RuntimeError("worker count mismatch")

            acknowledged = data["acknowledged_writes"]

            if sum(counts) != acknowledged:
                raise RuntimeError("acknowledgment mismatch")

            if data["measured_writes"] + data["late_writes"] != acknowledged:
                raise RuntimeError("measurement accounting mismatch")

            if data["aof_bound_bytes"] != budget(acknowledged):
                raise RuntimeError("AOF budget mismatch")

            shutdown_seconds = shutdown()

            recovery_seconds = None
            recovery_verified = False
            aof_bytes = None

            if persistent:
                aof_bytes = check_aof(directory, acknowledged)

                recovery_port, recovery_seconds = launch_server(
                    reopen=True
                )

                recovered = run_driver(
                    [
                        Path(__file__).resolve(),
                        "--verify",
                        str(recovery_port),
                        str(clients),
                        json.dumps(counts),
                    ],
                    "recovery-verification",
                )

                if recovered != {"status": "pass"}:
                    raise RuntimeError("recovery verification failed")

                shutdown()
                recovery_verified = True

                if check_aof(directory, acknowledged) != aof_bytes:
                    raise RuntimeError("read-only recovery changed AOF size")

            elif any(directory.iterdir()):
                raise RuntimeError("memory-only trial created AOF files")

        cooldown(root, baseline, out / "cooldown.jsonl")

        summary = dict(
            status="pass",
            policy=policy,
            clients=clients,
            seconds=seconds,
            mode="smoke-only" if seconds == 1 else "descriptive-final",
            startup_seconds=startup_seconds,
            shutdown_seconds=shutdown_seconds,
            recovery_seconds=recovery_seconds,
            recovery_verified=recovery_verified,
            aof_bytes=aof_bytes,
        )

        (out / "status.json").write_text(json.dumps(summary))
        return summary

    except BaseException as exc:
        (out / "status.json").write_text(
            json.dumps({"status": "failed", "error": str(exc)})
        )
        raise

    finally:
        try:
            stop(driver)
        finally:
            stop(server)


def main():
    if len(sys.argv) == 5 and sys.argv[1] == "--verify":
        port = int(sys.argv[2])
        clients = int(sys.argv[3])
        counts = json.loads(sys.argv[4])
        verify_recovery(port, clients, counts)
        print(json.dumps({"status": "pass"}))
        return

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("policy", choices=POLICIES)
    parser.add_argument("--clients", type=int, choices=(1, 16), required=True)
    parser.add_argument("--out", type=Path, required=True)

    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--smoke", action="store_true")
    mode.add_argument("--final", action="store_true")

    args = parser.parse_args()

    result = run(
        Path(__file__).resolve().parents[3],
        args.out.resolve(),
        args.policy,
        args.clients,
        1 if args.smoke else 5,
    )

    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
