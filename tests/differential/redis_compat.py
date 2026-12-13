#!/usr/bin/env python3
"""Compare the FerriteKV M2 RESP2 subset with a dedicated Redis process."""

import argparse
import base64
from collections import Counter
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import re
import selectors
import signal
import socket
import subprocess
import tempfile
import time

LOOPBACK = "127.0.0.1"
IO_TIMEOUT = 5
START_TIMEOUT = 5
STOP_TIMEOUT = 5
MAX_HEADER = 256
MAX_BULK = 1024 * 1024
MAX_FRAME = 2 * 1024 * 1024
CHUNK = 8192
CRLF = b"\r\n"

SEEDS = (16, 1601, 1602)
OPERATIONS = 1000
GENERATOR = "1"
MAX_VALUE = 512
KEYS = (
    b"", b"case", b"Case", b"CASE", b"nul\0key", b"cr\r\nlf",
    b"\xff\xfe", b"\0\xff\r\n",
) + tuple(f"key-{i:02d}".encode("ascii") for i in range(24))

OK = ("simple", b"OK")
PONG = ("simple", b"PONG")
NIL = ("null bulk", None)


class Discrepancy(Exception):
    """A completed comparison violated its predetermined rule."""


class EnvironmentFailure(Exception):
    """An exchange, startup, or cleanup could not be verified."""


def b64(data):
    return base64.b64encode(data).decode("ascii")


def executable_provenance(path):
    resolved = Path(path).resolve(strict=True)
    digest = hashlib.sha256()
    with resolved.open("rb") as executable:
        for chunk in iter(lambda: executable.read(1024 * 1024), b""):
            digest.update(chunk)
    return str(resolved), digest.hexdigest()


def remaining(deadline):
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError("deadline expired")
    return seconds


def request(args):
    return b"*%d\r\n" % len(args) + b"".join(
        b"$%d\r\n" % len(arg) + arg + CRLF for arg in args
    )


class Client:
    """One stream, with a bounded read-ahead buffer and per-reply wire capture."""

    def __init__(self, sock):
        self.sock = sock
        self.buffer = bytearray()
        self.wire = bytearray()

    def take(self, length, deadline):
        if len(self.wire) + length > MAX_FRAME:
            raise ValueError("response size exceeds parser limit")
        while len(self.buffer) < length:
            self.fill(deadline)
        data = bytes(self.buffer[:length])
        del self.buffer[:length]
        self.wire.extend(data)
        return data

    def fill(self, deadline):
        self.sock.settimeout(remaining(deadline))
        chunk = self.sock.recv(CHUNK)
        if not chunk:
            raise EOFError("EOF while reading a reply")
        # A payload is accumulated only up to its validated length plus read-ahead.
        self.buffer.extend(chunk)

    def line(self, deadline):
        while True:
            end = self.buffer.find(CRLF, 0, MAX_HEADER)
            if end >= 0:
                line = self.take(end + 2, deadline)[:-2]
                if b"\r" in line or b"\n" in line:
                    raise ValueError("embedded line terminator in response header")
                return line
            if len(self.buffer) >= MAX_HEADER:
                raise ValueError("response header exceeds parser limit")
            self.fill(deadline)

    def parse(self, deadline, depth=0):
        if depth > 4:
            raise ValueError("response nesting exceeds parser limit")
        line = self.line(deadline)
        prefix, body = line[:1], line[1:]
        if prefix == b"+":
            return ("simple", body)
        if prefix == b"-":
            return ("error", body)
        if prefix not in (b":", b"$", b"*"):
            raise ValueError(f"unexpected RESP2 prefix {prefix!r}")
        digits = rb"[+-]?[0-9]{1,19}" if prefix == b":" else rb"-?[0-9]{1,19}"
        if not re.fullmatch(digits, body):
            raise ValueError("invalid RESP2 number")
        number = int(body)
        if prefix == b":":
            if not -(2**63) <= number < 2**63:
                raise ValueError("RESP2 integer out of range")
            return ("integer", number)
        if prefix == b"*":
            if number == -1:
                return ("null array", None)
            if not 0 <= number <= 32:
                raise ValueError("response array length exceeds parser limit")
            return ("array", tuple(self.parse(deadline, depth + 1) for _ in range(number)))
        if number == -1:
            return NIL
        if not 0 <= number <= MAX_BULK:
            raise ValueError("response bulk length exceeds parser limit")
        payload = self.take(number + 2, deadline)
        if not payload.endswith(CRLF):
            raise ValueError("invalid bulk terminator")
        return ("bulk", payload[:-2])

    def receive(self, deadline):
        self.wire.clear()
        try:
            value = self.parse(deadline)
        except (ValueError, EOFError, OSError) as error:
            captured = self.wire + self.buffer
            raise EnvironmentFailure(
                f"{error}. Captured response bytes (base64): {b64(captured)}"
            ) from error
        return value, bytes(self.wire)

    def send(self, chunks, deadline):
        for chunk in chunks:
            self.sock.settimeout(remaining(deadline))
            self.sock.sendall(chunk)

    def finish(self):
        # All expected replies have arrived. Half-close to check for trailing bytes
        # through EOF without waiting for an arbitrary quiet period.
        self.sock.settimeout(IO_TIMEOUT)
        self.sock.shutdown(socket.SHUT_WR)
        extra = bytes(self.buffer) or self.sock.recv(CHUNK)
        if extra:
            raise Discrepancy(f"extra response bytes (base64): {b64(extra)}")


@dataclass(frozen=True)
class Case:
    name: str
    args: tuple
    ferrite: tuple
    redis: tuple | None = None
    category: str = "A"


def compare(case, ferrite, redis):
    expected_redis = case.ferrite if case.redis is None else case.redis
    if ferrite[0] != case.ferrite or redis[0] != expected_redis:
        def expected(reply):
            kind, value = reply
            if isinstance(value, bytes):
                value = {"base64": b64(value)}
            return {"type": kind, "value": value}

        raise Discrepancy({
            "case": case.name,
            "request_frame_base64": b64(request(case.args)),
            "rule": case.category,
            "expected_ferrite": expected(case.ferrite),
            "expected_redis": expected(expected_redis),
            "actual_ferrite_type": ferrite[0][0],
            "actual_redis_type": redis[0][0],
            "actual_ferrite_frame_base64": b64(ferrite[1]),
            "actual_redis_frame_base64": b64(redis[1]),
        })
    return case.category


class Report:
    def __init__(self):
        self.sections = {}
        self.reaped = Counter()
        self.intentional = []
        self.workloads = {}
        self.failures = []

    def record(self, section, case, category):
        commands = self.sections.setdefault(section, {})
        counts = commands.setdefault(case.args[0].upper().decode("ascii"), Counter())
        counts[category] += 1
        if category == "C":
            self.intentional.append(case.name)

    def result(self):
        totals = dict.fromkeys("ABCDE", 0)
        for commands in self.sections.values():
            for counts in commands.values():
                for category, count in counts.items():
                    totals[category] += count
        for failure in self.failures:
            totals[failure["category"]] += 1
        return {
            "counts": totals,
            "by_section_and_command": self.sections,
            "intentional_cases": self.intentional,
            "workloads": self.workloads,
            "servers_reaped_cleanly": self.reaped,
            "failures": self.failures,
            "status": "failed" if self.failures else "passed",
        }


class Pair:
    def __init__(self, clients, report, section):
        self.clients = clients
        self.report = report
        self.section = section

    def batch(self, cases, fragments=()):
        wire = b"".join(request(case.args) for case in cases)
        offsets = (0, *fragments, len(wire))
        chunks = [wire[start:end] for start, end in zip(offsets, offsets[1:])]
        replies = []
        for name, client in self.clients:
            deadline = time.monotonic() + IO_TIMEOUT
            try:
                client.send(chunks, deadline)
            except OSError as error:
                raise EnvironmentFailure(
                    f"{self.section}/{cases[0].name}: {name} write failed: {error}"
                ) from error
            received = []
            for case in cases:
                try:
                    received.append(client.receive(deadline))
                except EnvironmentFailure as error:
                    raise EnvironmentFailure(
                        f"{self.section}/{case.name}: {name}: {error}. "
                        f"Request frame (base64): {b64(request(case.args))}"
                    ) from error
            replies.append(received)
        for case, ferrite, redis in zip(cases, *replies, strict=True):
            try:
                category = compare(case, ferrite, redis)
            except Discrepancy as error:
                raise Discrepancy({"section": self.section, **error.args[0]}) from error
            self.report.record(self.section, case, category)

    def one(self, name, expected, *args):
        self.batch([Case(name, args, expected)])

    def finish(self):
        for name, client in self.clients:
            try:
                client.finish()
            except Discrepancy as error:
                raise Discrepancy(f"{self.section}/{name}: {error}") from error
            except OSError as error:
                raise EnvironmentFailure(
                    f"{self.section}/{name}: could not verify reply stream EOF: {error}"
                ) from error


def readiness(child, name, pattern):
    deadline = time.monotonic() + START_TIMEOUT
    log = bytearray()
    with selectors.DefaultSelector() as selector:
        selector.register(child.stdout, selectors.EVENT_READ)
        while len(log) < 32768:
            try:
                if not selector.select(remaining(deadline)):
                    break
            except TimeoutError:
                break
            chunk = os.read(child.stdout.fileno(), 4096)
            if not chunk:
                break
            log.extend(chunk)
            clean = re.sub(rb"\x1b\[[0-9;]*m", b"", log)
            marker = pattern.search(clean)
            if marker and child.poll() is None:
                return marker
    raise EnvironmentFailure(
        f"{name} did not announce a live listener (exit {child.poll()}). "
        f"Startup output: {bytes(log)!r}"
    )


@contextmanager
def server(name, executable, report):
    with tempfile.TemporaryDirectory(prefix=f"ferrite-diff-{name}-") as directory:
        env = os.environ.copy()
        args = [executable]
        if name == "redis":
            with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as reservation:
                reservation.bind((LOOPBACK, 0))
                port = reservation.getsockname()[1]
            # Redis 6 needs a concrete TCP port. If the reservation is taken
            # before Redis binds, its own readiness marker never appears.
            args += [
                "--bind", LOOPBACK, "--port", str(port), "--protected-mode", "yes",
                "--save", "", "--appendonly", "no", "--dir", directory,
                "--databases", "1", "--daemonize", "no", "--supervised", "no",
            ]
        else:
            env.pop("FERRITE_SHARD_COUNT", None)
            env.update(FERRITE_BIND_ADDR=f"{LOOPBACK}:0", RUST_LOG="info", NO_COLOR="1")

        child = subprocess.Popen(args, cwd=directory, env=env, stdout=subprocess.PIPE,
                                 stderr=subprocess.STDOUT)
        failed = False
        try:
            if name == "redis":
                marker = re.compile(rb"^%d:M [^\r\n]*Ready to accept connections\r?\n" % child.pid,
                                    re.MULTILINE)
                readiness(child, name, marker)
            else:
                marker = re.compile(rb"TCP accept loop started[^\r\n]*address=127\.0\.0\.1:(\d+) ")
                port = int(readiness(child, name, marker)[1])
            yield (name, child, port)
        except BaseException:
            failed = True
            raise
        finally:
            try:
                stop(child, name, directory)
            except (EnvironmentFailure, OSError, subprocess.SubprocessError) as error:
                if not failed:
                    raise
                report.failures.append({"category": "E", "detail": str(error)})
            else:
                report.reaped[name] += 1
            finally:
                child.stdout.close()


def stop(child, name, directory):
    was_running = child.poll() is None
    if was_running:
        child.terminate()
    try:
        status = child.wait(timeout=STOP_TIMEOUT)
    except subprocess.TimeoutExpired as error:
        child.kill()
        child.wait(timeout=STOP_TIMEOUT)
        raise EnvironmentFailure(f"{name} required forced shutdown") from error
    if not was_running or status != 0:
        raise EnvironmentFailure(f"{name} shutdown was not clean (exit {status})")
    if list(Path(directory).iterdir()):
        raise EnvironmentFailure(f"{name} created files in its temporary database directory")


def query(client, *args):
    deadline = time.monotonic() + IO_TIMEOUT
    client.send([request(args)], deadline)
    return client.receive(deadline)[0]


@contextmanager
def connect(servers, report, section):
    with ExitStack() as stack:
        clients = []
        for name, child, port in servers:
            if child.poll() is not None:
                raise EnvironmentFailure(f"{name} exited before connecting")
            sock = stack.enter_context(socket.create_connection((LOOPBACK, port), IO_TIMEOUT))
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            client = Client(sock)
            if name == "redis":
                kind, info = query(client, b"INFO", b"server")
                if kind != "bulk" or f"process_id:{child.pid}".encode() not in info.split(CRLF):
                    raise EnvironmentFailure("Redis INFO did not identify the launched child")
            if child.poll() is not None:
                raise EnvironmentFailure(f"{name} exited during connection setup")
            clients.append((name, client))
        pair = Pair(clients, report, section)
        yield pair
        pair.finish()


@contextmanager
def isolated(ferrite, redis, report, section):
    with server("ferrite", ferrite, report) as first, server("redis", redis, report) as second:
        servers = (first, second)
        with connect(servers, report, section) as pair:
            for name, client in pair.clients:
                if query(client, b"PING") != PONG or query(client, b"DBSIZE") != ("integer", 0):
                    raise EnvironmentFailure(f"{name} did not start with an empty database")
                if name == "redis":
                    for setting, value in ((b"save", b""), (b"appendonly", b"no")):
                        expected = ("array", (("bulk", setting), ("bulk", value)))
                        if query(client, b"CONFIG", b"GET", setting) != expected:
                            raise EnvironmentFailure(f"Redis persistence check failed for {setting!r}")
            yield servers, pair


def arity(name, *args):
    return Case(
        name, args, ("error", b"ERR wrong number of arguments for " + args[0]),
        ("error", b"ERR wrong number of arguments for '%s' command" % args[0].lower()),
        "B",
    )


def deterministic(ferrite, redis, report):
    section = "deterministic"
    with isolated(ferrite, redis, report, section) as (servers, primary):
        one = primary.one
        bulk = lambda value: ("bulk", value)
        integer = lambda value: ("integer", value)
        all_bytes = bytes(range(256))
        binary_key = b"key\x00\r\n\xff"
        binary_value = b"val\x00\r\n\xfe"
        missing = b"missing"

        one("initial dbsize", integer(0), b"DBSIZE")
        one("ping no argument", PONG, b"PING")
        one("ping ordinary", bulk(b"hello"), b"PING", b"hello")
        one("ping empty", bulk(b""), b"PING", b"")
        one("ping binary", bulk(binary_value), b"PING", binary_value)
        one("ping mixed case", PONG, b"pInG")
        for name, value in (
            ("ordinary", b"hello"), ("empty", b""), ("nul", b"a\x00b"),
            ("crlf", b"a\r\nb"), ("invalid utf8", b"\xff\xc0"), ("all bytes", all_bytes),
        ):
            one(f"echo {name}", bulk(value), b"ECHO", value)

        one("get missing", NIL, b"GET", missing)
        one("insert", OK, b"SET", b"k", b"first")
        one("dbsize after insert", integer(1), b"DBSIZE")
        one("read insertion", bulk(b"first"), b"GET", b"k")
        one("overwrite with NX as plain value", OK, b"SET", b"k", b"NX")
        one("dbsize after overwrite", integer(1), b"DBSIZE")
        one("read overwrite", bulk(b"NX"), b"GET", b"k")
        one("set empty key and value", OK, b"SET", b"", b"")
        one("get empty key and value", bulk(b""), b"GET", b"")
        one("set binary key and value", OK, b"SET", binary_key, binary_value)
        one("get binary key and value", bulk(binary_value), b"GET", binary_key)
        for key, value in ((b"Case", b"upper"), (b"case", b"lower")):
            one(f"set {key!r}", OK, b"SET", key, value)
        one("get upper", bulk(b"upper"), b"GET", b"Case")
        one("get lower", bulk(b"lower"), b"GET", b"case")
        one("get different case", NIL, b"GET", b"CASE")

        for name, value in (
            ("grow to 64 KiB", all_bytes * 256),
            ("grow to 1 MiB", all_bytes * 4096),
            ("shrink to one byte", b"x"), ("repeat one byte", b"x"),
        ):
            one(f"set {name}", OK, b"SET", b"k", value)
            one(f"get {name}", bulk(value), b"GET", b"k")

        one("exists present", integer(1), b"EXISTS", b"k")
        one("exists missing", integer(0), b"EXISTS", missing)
        one("exists multiple", integer(2), b"EXISTS", b"k", b"Case")
        one("exists duplicate present", integer(2), b"EXISTS", b"k", b"k")
        one("exists duplicate missing", integer(0), b"EXISTS", missing, missing)
        one("exists mixed duplicates", integer(3), b"EXISTS", b"k", missing, b"k", b"case", missing)
        one("exists binary and empty", integer(2), b"EXISTS", binary_key, b"")
        one("dbsize after mixed binary writes", integer(5), b"DBSIZE")

        one("delete existing", integer(1), b"DEL", b"k")
        one("dbsize after delete", integer(4), b"DBSIZE")
        one("delete missing", integer(0), b"DEL", missing)
        one("repeat delete", integer(0), b"DEL", b"k")
        one("delete multiple existing", integer(2), b"DEL", b"Case", b"case")
        one("delete mixed present and missing", integer(1), b"DEL", binary_key, missing)
        one("delete duplicate empty key", integer(1), b"DEL", b"", b"")
        one("dbsize after duplicate deletion", integer(0), b"DBSIZE")

        primary.batch([
            Case("pipeline set", (b"SET", binary_key, binary_value), OK),
            Case("pipeline get", (b"GET", binary_key), bulk(binary_value)),
            arity("ping surplus", b"PING", b"a", b"b"),
            arity("echo missing", b"ECHO"),
            arity("echo surplus", b"ECHO", b"a", b"b"),
            arity("set missing both", b"SET"),
            arity("set missing value", b"SET", binary_key),
            arity("get missing", b"GET"),
            arity("get surplus", b"GET", binary_key, b"extra"),
            arity("del missing", b"DEL"),
            arity("exists missing", b"EXISTS"),
            arity("dbsize surplus", b"DBSIZE", b"extra"),
            Case("trailing SET NX", (b"SET", binary_key, b"replacement", b"NX"),
                 ("error", b"ERR unsupported SET options"), NIL, "C"),
            Case("TYPE outside subset", (b"TYPE", binary_key),
                 ("error", b"ERR unsupported command"), ("simple", b"string"), "C"),
            Case("pipeline read after errors", (b"GET", binary_key), bulk(binary_value)),
            Case("pipeline exists", (b"EXISTS", binary_key, missing, binary_key), integer(2)),
            Case("pipeline dbsize", (b"DBSIZE",), integer(1)),
        ])

        echo = Case("fragmented binary echo", (b"ECHO", all_bytes), bulk(all_bytes))
        payload_start = len(request(echo.args)) - len(all_bytes) - len(CRLF)
        primary.batch([echo], fragments=(3, payload_start + 1, payload_start + 128))

        # Each command completes on both servers before a dependent observation.
        with connect(servers, report, section) as observer:
            observer.one("second connection sees insert", bulk(binary_value), b"GET", binary_key)
            observer.one("second connection overwrites", OK, b"SET", binary_key, b"")
            one("first connection sees overwrite", bulk(b""), b"GET", binary_key)
        with connect(servers, report, section) as reconnected:
            reconnected.one("reconnected read", bulk(b""), b"GET", binary_key)
            reconnected.one("reconnected delete", integer(1), b"DEL", binary_key)
        one("first connection sees delete", NIL, b"GET", binary_key)
        one("final deterministic dbsize", integer(0), b"DBSIZE")


def generated(rng):
    choice = rng.randrange(12)
    key = rng.choice(KEYS)
    if choice < 4:
        return b"SET", key, rng.randbytes(rng.randrange(MAX_VALUE + 1))
    if choice < 7:
        return b"GET", key
    if choice == 7:
        return b"DEL", key
    if choice == 8:
        return b"DEL", key, *(rng.choice(KEYS) for _ in range(rng.randint(1, 5)))
    if choice == 9:
        return b"EXISTS", key, rng.choice(KEYS), key
    if choice == 10:
        return b"EXISTS", key
    return (b"DBSIZE",)


def expectation(state, args, coverage):
    command, *items = args
    if command == b"SET":
        key, value = items
        coverage["replacements" if key in state else "insertions"] += 1
        state[key] = value
        return OK
    if command == b"GET":
        return ("bulk", state[items[0]]) if items[0] in state else NIL
    if command == b"DEL":
        removed = state.keys() & set(items)
        for key in removed:
            del state[key]
        coverage["single_deletes" if len(items) == 1 else "multi_deletes"] += 1
        return "integer", len(removed)
    if command == b"EXISTS":
        if len(set(items)) < len(items):
            coverage["duplicate_exists"] += 1
        return "integer", sum(key in state for key in items)
    if command == b"DBSIZE":
        return "integer", len(state)
    raise ValueError(f"unmodeled command {command!r}")


def workload(ferrite, redis, report, seed):
    rng = random.Random(seed)
    state = {}
    coverage = Counter()
    commands = hashlib.sha256()
    section = f"seed-{seed}"
    with isolated(ferrite, redis, report, section) as (_, pair):
        for index in range(OPERATIONS):
            args = generated(rng)
            commands.update(request(args))
            pair.one(f"seed {seed} operation {index + 1}", expectation(state, args, coverage), *args)
        if len(coverage) != 5:
            raise EnvironmentFailure(f"seed {seed} missed required generator coverage: {coverage}")

        pair.section = f"{section}-final"
        for index, key in enumerate(KEYS):
            args = (b"GET", key)
            pair.one(f"final key {index}", expectation(state, args, coverage), *args)
        # Every known key has been checked. An exact count rules out extras.
        pair.one("exact final dbsize", ("integer", len(state)), b"DBSIZE")

    present = b"".join(request((key, state[key])) for key in sorted(state))
    report.workloads[section] = {
        "seed": seed,
        "request_sha256": commands.hexdigest(),
        "coverage": coverage,
        "final_state": {
            "keys_checked": len(KEYS),
            "dbsize": len(state),
            "entries_sha256": hashlib.sha256(present).hexdigest(),
            "verified": True,
        },
    }


def campaign(ferrite, redis, report):
    deterministic(ferrite, redis, report)
    for seed in SEEDS:
        workload(ferrite, redis, report, seed)


def version(*args):
    return subprocess.check_output(args, text=True, stderr=subprocess.STDOUT, timeout=5).strip()


def metadata(ferrite, redis):
    ferrite_path, ferrite_sha256 = executable_provenance(ferrite)
    root = Path(__file__).absolute().parents[2]
    return {
        "revision": version("git", "-C", root, "rev-parse", "HEAD"),
        "ferrite_invocation_path": ferrite_path,
        "ferrite_sha256": ferrite_sha256,
        "redis_invocation_path": redis,
        "redis_version": version(redis, "--version"),
        "rustc": version("rustc", "--version"),
        "cargo": version("cargo", "--version"),
        "python": platform.python_version(),
        "platform": platform.platform(),
        "generator": {
            "version": GENERATOR, "seeds": SEEDS, "operations_per_seed": OPERATIONS,
            "keys": len(KEYS), "max_value_bytes": MAX_VALUE, "max_key_arguments": 6,
        },
    }


def interrupted(signum, _frame):
    raise EnvironmentFailure(f"interrupted by signal {signum}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ferrite", required=True, help="path to a release ferrite-kv executable")
    parser.add_argument("--redis", required=True, help="path to redis-server (symlink accepted)")
    args = parser.parse_args(argv)
    # Keep the executable's invocation name. Ubuntu's redis-server symlink
    # targets a multicall binary that uses argv[0] to select its mode.
    ferrite, redis = (os.path.abspath(path) for path in (args.ferrite, args.redis))
    report = Report()
    environment = {}
    try:
        environment = metadata(ferrite, redis)
        ferrite = environment["ferrite_invocation_path"]
        campaign(ferrite, redis, report)
    except Discrepancy as error:
        report.failures.append({"category": "D", "detail": error.args[0]})
    except (Exception, KeyboardInterrupt) as error:
        report.failures.append({"category": "E", "detail": f"{type(error).__name__}: {error}"})
    print(json.dumps({"environment": environment, **report.result()}, indent=2, sort_keys=True))
    return 1 if report.failures else 0


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupted)
    raise SystemExit(main())
