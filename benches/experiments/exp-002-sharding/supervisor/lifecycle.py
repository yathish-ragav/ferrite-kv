"""Own and reap one server and one driver under monotonic deadlines."""

from dataclasses import dataclass
from itertools import islice
import os
from pathlib import Path
import re
import selectors
import signal
import socket
import subprocess
import sys
import time

from .configuration import Invalid, canonical, require
from .provenance import base_environment, runtime_settings
from .resources import ResourceInvalid, controls, frequency_policy, platform_profile, power, require_resources, sample
from .qualification import POLICY, PREPARATION
from .readiness import DENIED, NS, PASS, UNCERTAIN, elapsed_ms, guard_status
from .storage import (ATTEMPT_RESERVE, LOG_ALLOWANCE, SAMPLE_BYTES, SAMPLE_COUNT_LIMIT,
                      TERMINAL_RESERVE, check_free)
from .validation import REPORT_LIMIT, DriverFailure, arguments, invocation, validate_report

ANSI = re.compile(rb"\x1b\[[0-9;]*m")
PREFIX = rb"[0-9TZ:.+-]+\s+INFO\s+ferrite_kv::server::listener: "
ADDRESS = rb"address=(127\.0\.0\.1):([1-9][0-9]{0,4})"
START = re.compile(PREFIX + rb"TCP accept loop started " + ADDRESS +
                   rb" max_connections=([1-9][0-9]*) storage_shards=([1-9][0-9]*)")
BOUND = re.compile(PREFIX + rb"TCP listener bound " + ADDRESS)
STREAMS = ("server.stdout", "server.stderr", "driver.stdout", "driver.stderr")
LOG_LIMIT = LOG_ALLOWANCE


class AttemptError(ValueError):
    def __init__(self, category, reason):
        super().__init__(reason)
        self.category = category


@dataclass(frozen=True)
class Deadlines:
    readiness: float = 10
    probe: float = 5
    graceful: float = 15
    force: float = 5
    overall: float = 240


class Stop:
    """A signal sets a flag so child registration and durable writes can finish."""

    signum = None

    def __enter__(self):
        self.previous = {sig: signal.signal(sig, self.receive)
                         for sig in (signal.SIGINT, signal.SIGTERM)}
        return self

    def __exit__(self, *_):
        for sig, handler in self.previous.items():
            signal.signal(sig, handler)

    def receive(self, signum, _frame):
        if self.signum is None:
            self.signum = signum

    def check(self):
        if self.signum is not None:
            raise AttemptError("interrupted", f"received {signal.Signals(self.signum).name}")


class LaunchGuard:
    """One preparation per session. Only its first server consumes the guard."""

    def __init__(self, rows, seal, verify, poll, clock=time.monotonic_ns):
        self.rows = rows
        self.seal = seal
        self.verify = verify
        self.poll = poll
        self.clock = clock
        self.record = None
        self.start = self.end = None

    def admit(self, sample, attempt_ns):
        self.verify()
        status = guard_status(self.rows, sample, attempt_ns, self.start, self.end, self.end)
        self.poll()
        # No publication or validation I/O between this clock read and Popen.
        admission = self.clock()
        deadline = self.rows[-1]["end_ns"] + PREPARATION["max_launch_ms"] * NS
        if status == PASS and not self.end <= admission <= deadline:
            status = UNCERTAIN
        self.record = {"attempt_ns": attempt_ns, "start_ns": self.start, "end_ns": self.end,
                       "admission_ns": admission,
                       "preparation_sha256": self.seal, "status": status}
        if status != PASS:
            raise AttemptError(DENIED[status], "first-child launch guard rejected")


class Capture:
    """Pump both pipes of every live child with a per-stream retained byte cap."""

    def __init__(self, directory):
        self.directory = directory
        self.selector = selectors.DefaultSelector()
        self.streams = {name: bytearray() for name in STREAMS}
        self.truncated = dict.fromkeys(STREAMS, False)
        self.pipes = {}
        self.children = {}

    def spawn(self, role, args, env, before_spawn=None):
        if before_spawn:
            before_spawn()
        child = subprocess.Popen(args, cwd=self.directory, env=env, stdin=subprocess.DEVNULL,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 start_new_session=True)
        self.children[role] = child
        for name, pipe in ((f"{role}.stdout", child.stdout), (f"{role}.stderr", child.stderr)):
            self.pipes[name] = pipe
            os.set_blocking(pipe.fileno(), False)
            self.selector.register(pipe, selectors.EVENT_READ, name)
        return child

    def pump(self, delay=0):
        for key, _ in self.selector.select(max(0, delay)):
            try:
                data = os.read(key.fd, 16384)
            except BlockingIOError:
                continue
            if not data:
                self.selector.unregister(key.fd)
                continue
            name = key.data
            buf = self.streams[name]
            cap = REPORT_LIMIT if name == "driver.stdout" else LOG_LIMIT
            kept = cap - len(buf)
            buf.extend(data[:kept])
            if len(data) > kept:
                self.truncated[name] = True

    def check(self):
        if any(self.truncated.values()):
            raise AttemptError("invalid_driver_report" if self.truncated["driver.stdout"]
                               else "execution_failure", "child output exceeded a retention limit")

    def drained(self, role):
        return all(not key.data.startswith(f"{role}.") for key in self.selector.get_map().values())

    def publish(self):
        for name, data in self.streams.items():
            with (self.directory / name).open("xb") as stream:
                stream.write(data)
                stream.flush()
                os.fsync(stream.fileno())

    def close(self):
        self.selector.close()
        for pipe in self.pipes.values():
            pipe.close()


def readiness(output, expected_shards, final=False):
    """Parse exact complete tracing records, including any later conflicts."""
    clean = ANSI.sub(b"", output)
    lines = clean.split(b"\n")
    results = {}
    for kind, phrase, pattern in (("bound", b"TCP listener bound", BOUND),
                                  ("ready", b"TCP accept loop started", START)):
        complete = [line for line in lines[:-1] if phrase in line]
        if len(complete) > 1 or (final and phrase in lines[-1]):
            raise AttemptError("execution_failure", f"duplicate or incomplete server {kind} event")
        if complete:
            match = pattern.fullmatch(complete[0])
            if match is None or not 1 <= int(match[2]) <= 65535:
                raise AttemptError("execution_failure", f"malformed server {kind} event")
            results[kind] = f"127.0.0.1:{int(match[2])}"
            if kind == "ready" and int(match[4]) != expected_shards:
                raise AttemptError("provenance_mismatch", "unexpected effective server shard count")
    if "ready" not in results:
        return None
    if results.get("bound") != results["ready"]:
        raise AttemptError("execution_failure", "missing or conflicting server bound address")
    return results["ready"]


def verify_listener(child, executable, endpoint):
    """Confirm the live Linux child owns the exact listening socket before probing."""
    proc = Path("/proc") / str(child.pid)
    port = int(endpoint.split(":")[1])
    local_address = f"{int.from_bytes(socket.inet_aton('127.0.0.1'), sys.byteorder):08X}:{port:04X}"
    if child.poll() is not None:
        raise AttemptError("execution_failure", "server exited before listener verification")
    try:
        running = (proc / "exe").stat()
        if (running.st_dev, running.st_ino) != (executable["device"], executable["inode"]):
            raise AttemptError("provenance_mismatch", "running server executable differs from recorded image")
        sockets = set()
        for fd in islice((proc / "fd").iterdir(), 4097):
            try:
                target = os.readlink(fd)
            except FileNotFoundError:
                continue
            if target.startswith("socket:["):
                sockets.add(target[8:-1])
        with (proc / "net/tcp").open(encoding="ascii") as table:
            next(table, None)
            for line in islice(table, 65536):
                cols = line.split()
                if len(cols) >= 10 and cols[1] == local_address and cols[3] == "0A" and cols[9] in sockets:
                    if child.poll() is None:
                        return
    except OSError as error:
        raise AttemptError("execution_failure", "owned listener identity unavailable") from error
    raise AttemptError("execution_failure", "announced listener does not belong to the live server")


def worker_count(child, proc=Path("/proc")):
    tasks = proc / str(child.pid) / "task"
    try:
        return sum((task / "comm").read_text(encoding="ascii").strip() == "tokio-rt-worker"
                   for task in islice(tasks.iterdir(), 4097))
    except OSError as error:
        raise AttemptError("execution_failure", "server worker observation unavailable") from error


def probe(child, executable, endpoint, deadline, check):
    port = int(endpoint.split(":")[1])

    def remaining():
        check()
        value = deadline - time.monotonic()
        if value <= 0:
            raise AttemptError("timeout", "readiness connection-check deadline exceeded")
        return value

    try:
        with socket.create_connection(("127.0.0.1", port), timeout=remaining()) as connection:
            verify_listener(child, executable, endpoint)
            for request, expect in ((b"*1\r\n$4\r\nPING\r\n", b"+PONG\r\n"),
                                    (b"*1\r\n$6\r\nDBSIZE\r\n", b":0\r\n")):
                connection.settimeout(remaining())
                connection.sendall(request)
                received = b""
                while len(received) < len(expect):
                    connection.settimeout(min(remaining(), 0.1))
                    try:
                        chunk = connection.recv(len(expect) - len(received))
                    except socket.timeout:
                        continue
                    if not chunk:
                        break
                    received += chunk
                if received != expect:
                    raise AttemptError("correctness_failure", "startup PING or empty DBSIZE did not match")
            connection.shutdown(socket.SHUT_WR)
            while True:
                connection.settimeout(min(remaining(), 0.1))
                try:
                    if connection.recv(1):
                        raise AttemptError("correctness_failure", "extra readiness probe response")
                    break
                except socket.timeout:
                    continue
    except socket.timeout as error:
        raise AttemptError("timeout", "readiness connection-check deadline exceeded") from error
    except OSError as error:
        raise AttemptError("execution_failure", "readiness connection check failed") from error
    verify_listener(child, executable, endpoint)


def cleanup(capture, deadlines, overall_end):
    """Signal direct, owned children and let Popen reap them while draining pipes."""
    results = {role: {"pid": child.pid, "terminated": False, "forced": False, "reaped": False,
                      "returncode": None} for role, child in capture.children.items()}
    issues = []
    io_failed = False

    def poll_until(end):
        nonlocal io_failed
        while True:
            for role, child in capture.children.items():
                result = results[role]
                result["returncode"] = child.poll()
                result["reaped"] = result["returncode"] is not None
            if all(result["reaped"] for result in results.values()) and not capture.selector.get_map():
                break
            delay = min(0.05, end - time.monotonic())
            if delay <= 0:
                break
            if io_failed:
                time.sleep(delay)
                continue
            try:
                capture.pump(delay)
            except OSError:
                io_failed = True
                issues.append("output pipe drain failed during cleanup")

    def send(method, flag):
        for role, child in reversed(tuple(capture.children.items())):
            if child.poll() is None:
                try:
                    getattr(child, method)()
                    results[role][flag] = True
                except OSError:
                    issues.append(f"could not signal owned {role}")

    send("terminate", "terminated")
    if results:
        poll_until(min(overall_end - deadlines.force, time.monotonic() + deadlines.graceful))
    send("kill", "forced")
    if results and (any(result["forced"] or not result["reaped"] for result in results.values())
                    or capture.selector.get_map()):
        poll_until(min(overall_end, time.monotonic() + deadlines.force))
    if any(result["forced"] or not result["reaped"] for result in results.values()):
        issues.append("forced or unreaped owned process")
    if capture.selector.get_map():
        issues.append("owned output pipes did not reach EOF")
    return results, issues


def execute(directory, run, config, executables, paths, suspend_file, stop,
            started_ns=None, deadlines=Deadlines(), storage_guard=False, launch_guard=None):
    clock = launch_guard.clock if launch_guard else time.monotonic_ns
    started_ns = clock() if started_ns is None else started_ns
    started = started_ns / 1_000_000_000
    overall_end = started + deadlines.overall
    work_end = overall_end - deadlines.graceful - deadlines.force
    next_sample = started
    records = 0
    telemetry_bytes = 0
    observation = None
    summary = None
    endpoint = None
    workers = None
    expected = None
    detail = None
    code = "valid"
    env = base_environment()
    overrides = runtime_settings(run["shards"], config["server_workers"])
    policy = config["resources"]
    pilot = config["campaign_mode"] == "pilot"
    guard = None
    if pilot:
        require(launch_guard is not None, "missing session preparation")
        if launch_guard.record is None:
            guard = launch_guard
        else:
            require(launch_guard.record["status"] == PASS, "rejected session launch")
        policy = policy | {"minimum_available_memory_bytes": POLICY["memory"]["minimum_bytes"]}

    children = Capture(directory)
    with (directory / "resources.jsonl").open("xb") as samples:
        def observe(cooldown_start=None):
            nonlocal records, next_sample, observation, telemetry_bytes
            if guard and not records:
                guard.start = clock()
            observation = sample(paths, children.children.get("server"), children.children.get("driver"),
                                 pilot=pilot)
            if pilot:
                observation["controls"] = controls(frequency_policy(), power(), platform_profile() or "unavailable")
                observation["cooldown_ms"] = (None if cooldown_start is None else
                                              int((time.monotonic() - cooldown_start) * 1000))
            completed = clock()
            if guard and not records:
                guard.end = completed
            observation["elapsed_ms"] = elapsed_ms(started_ns, completed)
            raw = canonical(observation)
            if records >= SAMPLE_COUNT_LIMIT or len(raw) > SAMPLE_BYTES // SAMPLE_COUNT_LIMIT:
                raise ResourceInvalid("resource telemetry exceeded its bounds")
            if storage_guard:
                check_free(directory, observation["disks"]["output"]["available_bytes"],
                           policy["disk_floor_bytes"], ATTEMPT_RESERVE + TERMINAL_RESERVE - telemetry_bytes)
            samples.write(raw)
            telemetry_bytes += len(raw)
            samples.flush()
            records += 1
            next_sample = time.monotonic() + policy["sample_interval_seconds"]

        def check(end=work_end):
            stop.check()
            if time.monotonic() >= end:
                raise AttemptError("timeout", "attempt phase deadline exceeded")
            children.pump()
            children.check()
            if time.monotonic() >= next_sample:
                observe()
                require_resources(observation, policy, suspend_file)

        def before_spawn():
            if guard:
                guard.admit(observation, started_ns)
            else:
                launch_guard.poll()

        try:
            check()
            server = children.spawn("server", [executables["server"]["path"]], env | overrides,
                                    **({"before_spawn": before_spawn} if pilot else {}))
            ready_end = min(work_end, time.monotonic() + deadlines.readiness)
            while endpoint is None:
                check(ready_end)
                if server.poll() is not None:
                    raise AttemptError("execution_failure", f"server exited during startup ({server.returncode})")
                endpoint = readiness(children.streams["server.stdout"], run["shards"])
                if endpoint is None:
                    children.pump(min(0.05, ready_end - time.monotonic()))
            verify_listener(server, executables["server"], endpoint)
            workers = worker_count(server)
            if workers != config["server_workers"]:
                raise AttemptError("provenance_mismatch", "unexpected observed Tokio worker count")
            probe_end = min(work_end, time.monotonic() + deadlines.probe)
            probe(server, executables["server"], endpoint, probe_end, lambda: check(probe_end))
            expected = invocation(run, config, endpoint)
            check()
            driver = children.spawn("driver", [executables["driver"]["path"], *arguments(expected)], env)
            observe()
            require_resources(observation, policy, suspend_file)
            while True:
                check()
                if server.poll() is not None:
                    raise AttemptError("execution_failure", f"server exited during driver lifetime ({server.returncode})")
                if driver.poll() is not None and children.drained("driver"):
                    break
                children.pump(min(0.05, work_end - time.monotonic()))
            record = validate_report(bytes(children.streams["driver.stdout"]), driver.returncode, expected)
            check()
            summary = {name: record[name] for name in ("correctness", "warmup", "cohort")}
            summary["workload_fingerprint"] = record["workload"]["fingerprint"]
            summary["measurement_present"] = record["measurement"] is not None
        except (AttemptError, DriverFailure) as error:
            code, detail = error.category, str(error)
        except ResourceInvalid as error:
            code, detail = "resource_invalid", str(error)
        except Invalid as error:
            code, detail = "invalid_driver_report", str(error)
        except OSError as error:
            code, detail = "execution_failure", f"OS operation failed ({error.errno})"
        finally:
            try:
                processes, issues = cleanup(children, deadlines, overall_end)
            finally:
                children.close()

        if code == "valid":
            try:
                children.check()
                if readiness(children.streams["server.stdout"], run["shards"], final=True) != endpoint:
                    raise AttemptError("execution_failure", "readiness record disappeared")
                if (processes["server"]["returncode"] != 0 or not processes["server"]["terminated"] or
                        b"FerriteKV shutdown complete" not in children.streams["server.stdout"]):
                    issues.append("server graceful shutdown did not complete")
                stop.check()
            except AttemptError as error:
                code, detail = error.category, str(error)
        try:
            observe()
            if code == "valid":
                require_resources(observation, policy, suspend_file)
        except ResourceInvalid as error:
            if code == "valid":
                code, detail = "resource_invalid", str(error)
        # For authorized pilots, include recovery in the same bounded and
        # checksummed stream. Children have already been reaped.
        if pilot and code == "valid" and not issues:
            try:
                recovery = time.monotonic()
                while time.monotonic() - recovery < config["cooldown_seconds"]:
                    stop.check()
                    if time.monotonic() >= next_sample:
                        observe()
                        require_resources(observation, policy, suspend_file)
                    time.sleep(0.1)
                observe(recovery)
                require_resources(observation, policy, suspend_file)
            except AttemptError as error:
                code, detail = error.category, str(error)
            except ResourceInvalid as error:
                code, detail = "resource_invalid", str(error)
        samples.flush()
        os.fsync(samples.fileno())

    children.publish()
    if issues:
        prior = {"status": code, "reason": detail}
        code, detail = "cleanup_failure", "; ".join(issues)
    else:
        prior = None
    return {
        **({"launch": guard.record} if guard else {}),
        "status": code, "reason": detail, "prior_result": prior,
        "elapsed_ms": elapsed_ms(started_ns, clock()),
        "server_runtime_environment": overrides,
        "endpoint": endpoint, "effective_shards": run["shards"] if endpoint else None,
        "observed_server_tokio_workers": workers, "driver_configuration": expected,
        "processes": processes, "output_truncated": children.truncated, "resource_samples": records,
        "report_summary": summary if code == "valid" else None,
    }
