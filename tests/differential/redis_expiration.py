#!/usr/bin/env python3
"""Scoped M3 expiration correctness checks against Redis 6.0.16."""

import argparse
from dataclasses import dataclass
import json
import os
import re
import signal
import time

import redis_compat as compat
from redis_compat import Case, NIL, OK, PONG, arity, b64, request


@dataclass(frozen=True)
class TimedTtl:
    name: str
    key: bytes
    seconds: int

    @property
    def args(self):
        return b"TTL", self.key


def integer(value):
    return "integer", value


def ttl_bounds(seconds, start_ns, end_ns):
    # Round the upper elapsed bound up to milliseconds, with one extra
    # millisecond for wall-clock quantization (expiration contract).
    elapsed_ms = (end_ns - start_ns + 999_999) // 1_000_000 + 1
    if end_ns < start_ns or elapsed_ms >= seconds * 1000:
        raise compat.EnvironmentFailure("TTL timing bracket is inconclusive")
    return (seconds * 1000 - elapsed_ms + 500) // 1000, seconds


def compare_ttl(reply, bounds):
    low, high = bounds
    if reply[0] != "integer" or not low <= reply[1] <= high:
        raise compat.Discrepancy("TTL reply outside its assignment-to-observation bracket")


class ExpirationReport(compat.Report):
    def __init__(self):
        super().__init__()
        self.exchanges = []
        self.assignments = {}
        self.timed = 0

    def result(self):
        result = super().result()
        result["counts"]["T"] = self.timed
        result["exchanges"] = self.exchanges
        return result


def batch(pair, cases):
    """Send one ordered pipeline per server and retain every typed wire reply."""
    wire = b"".join(request(case.args) for case in cases)
    report = pair.report
    exchanges = [
        {"section": pair.section, "case": case.name,
         "request_frame_base64": b64(request(case.args)), "servers": {}}
        for case in cases
    ]
    report.exchanges.extend(exchanges)
    replies = {}
    for name, client in pair.clients:
        start_ns = time.monotonic_ns()
        deadline = time.monotonic() + compat.IO_TIMEOUT
        client.send([wire], deadline)
        replies[name] = []
        for exchange in exchanges:
            try:
                reply = client.receive(deadline)
            except compat.EnvironmentFailure as error:
                raise compat.EnvironmentFailure(f"{name}/{exchange['case']}: {error}") from error
            observation = {
                "send_start_ns": start_ns, "reply_end_ns": time.monotonic_ns(),
                "reply_type": reply[0][0], "reply_frame_base64": b64(reply[1]),
            }
            exchange["servers"][name] = observation
            replies[name].append(reply)

    for index, (case, exchange) in enumerate(zip(cases, exchanges, strict=True)):
        if isinstance(case, TimedTtl):
            exchange["rule"] = "T"
            for name, observation in exchange["servers"].items():
                seconds, assigned_ns = report.assignments[(name, case.key)]
                if seconds != case.seconds:
                    raise compat.EnvironmentFailure("TTL case references the wrong assignment")
                bounds = ttl_bounds(seconds, assigned_ns, observation["reply_end_ns"])
                observation.update(assignment_start_ns=assigned_ns, ttl_bounds=bounds)
                try:
                    compare_ttl(replies[name][index][0], bounds)
                except compat.Discrepancy as error:
                    raise compat.Discrepancy({"case": case.name, "server": name,
                                              "detail": str(error), "bounds": bounds}) from error
            report.timed += 1
        else:
            exchange["rule"] = case.category
            category = compat.compare(case, replies["ferrite"][index], replies["redis"][index])
            report.record(pair.section, case, category)
            # Record the start of a verified positive assignment. For a
            # pipeline, the start of the whole send is a conservative bound.
            if case.args[0].upper() == b"EXPIRE" and case.ferrite == integer(1):
                key, seconds = case.args[1], int(case.args[2])
                if seconds > 0:
                    for name, observation in exchange["servers"].items():
                        report.assignments[(name, key)] = (seconds, observation["send_start_ns"])
        exchange["verified"] = True


def expiration(ferrite, redis, report):
    key = b"K\x00\r\n\xff"
    missing = b"k\x00\r\n\xff"
    value = b"\x00\xfe\r\n"
    bulk = ("bulk", value)
    invalid = ("error", b"ERR value is not an integer or out of range")
    section = "expiration"
    with compat.isolated(ferrite, redis, report, section) as (servers, primary):
        batch(primary, [
            arity("expire no arguments", b"EXPIRE"),
            arity("expire missing duration", b"EXPIRE", key),
            arity("expire surplus before integer parsing", b"EXPIRE", key, b"bad", b"NX"),
            arity("ttl missing key", b"TTL"),
            arity("ttl surplus", b"TTL", key, b"extra"),
            Case("missing TTL", (b"TTL", key), integer(-2)),
            Case("missing positive EXPIRE", (b"EXPIRE", key, b"120"), integer(0)),
            Case("missing zero EXPIRE", (b"EXPIRE", key, b"0"), integer(0)),
            Case("missing negative EXPIRE", (b"EXPIRE", key, b"-2"), integer(0)),
            Case("invalid integer before lookup", (b"EXPIRE", key, b"bad"), invalid),
            Case("binary insert", (b"SET", key, value), OK),
            Case("permanent TTL", (b"TTL", key), integer(-1)),
        ])
        # No signed multiplication/addition overflow inputs are sent to Redis.
        for token in (b"", b"-", b"+", b"+1", b"-0", b"00", b"01", b"-01",
                      b" 1", b"1 ", b"1\n", b"1.0", b"1e2", b"1x", b"1\0",
                      b"\xff", "１".encode()):
            batch(primary, [Case(f"invalid integer {token!r}", (b"EXPIRE", key, token), invalid)])
        batch(primary, [
            Case("invalid integers leave key permanent", (b"TTL", key), integer(-1)),
            Case("positive assignment", (b"eXpIrE", key, b"120"), integer(1)),
            TimedTtl("assigned TTL", key, 120),
            Case("binary key case sensitivity", (b"TTL", missing), integer(-2)),
            Case("volatile value", (b"GET", key), bulk),
            Case("renewal", (b"EXPIRE", key, b"240"), integer(1)),
            TimedTtl("renewed TTL", key, 240),
            Case("shortening", (b"EXPIRE", key, b"90"), integer(1)),
            TimedTtl("shortened TTL", key, 90),
            Case("malformed renewal", (b"EXPIRE", key, b"-0"), invalid),
            TimedTtl("TTL after invalid renewal", key, 90),
            Case("duplicate existence", (b"EXISTS", key, missing, key), integer(2)),
            Case("size while deadline is far in future", (b"DBSIZE",), integer(1)),
        ])
        with compat.connect(servers, report, section) as observer:
            batch(observer, [
                TimedTtl("second connection sees shortening", key, 90),
                Case("second connection renews", (b"EXPIRE", key, b"180"), integer(1)),
            ])
        with compat.connect(servers, report, section) as reconnected:
            batch(reconnected, [
                TimedTtl("reconnection sees renewal", key, 180),
                Case("reconnection sees value", (b"GET", key), bulk),
                Case("identical plain SET clears deadline", (b"SET", key, value), OK),
                Case("permanent after SET", (b"TTL", key), integer(-1)),
            ])
        batch(primary, [
            Case("original connection sees cleared deadline", (b"tTl", key), integer(-1)),
            Case("immediate zero on permanent", (b"EXPIRE", key, b"0"), integer(1)),
            Case("zero removed value", (b"GET", key), NIL),
            Case("zero removed TTL", (b"TTL", key), integer(-2)),
            Case("repeat zero", (b"EXPIRE", key, b"0"), integer(0)),
            Case("empty key and value", (b"SET", b"", b""), OK),
            Case("empty key assignment", (b"EXPIRE", b"", b"120"), integer(1)),
            TimedTtl("empty key TTL", b"", 120),
            Case("immediate negative on volatile", (b"EXPIRE", b"", b"-2"), integer(1)),
            Case("negative removed TTL", (b"TTL", b""), integer(-2)),
            Case("negative removed existence", (b"EXISTS", b""), integer(0)),
            Case("repeat negative", (b"EXPIRE", b"", b"-2"), integer(0)),
            Case("final empty size", (b"DBSIZE",), integer(0)),
            Case("pipeline remains usable", (b"PING",), PONG),
        ])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ferrite", required=True)
    parser.add_argument("--redis", required=True)
    args = parser.parse_args(argv)
    ferrite, redis = (os.path.abspath(path) for path in (args.ferrite, args.redis))
    report = ExpirationReport()
    environment = {}
    try:
        environment = compat.metadata(ferrite, redis)
        environment.pop("generator")
        if not re.search(r"\bv=6\.0\.16(?:\s|$)", environment["redis_version"]):
            raise compat.EnvironmentFailure("Redis 6.0.16 is required")
        resolved, digest = compat.executable_provenance(redis)
        environment.update(redis_resolved_path=resolved, redis_sha256=digest)
        expiration(environment["ferrite_invocation_path"], redis, report)
    except compat.Discrepancy as error:
        report.failures.append({"category": "D", "detail": error.args[0]})
    except (Exception, KeyboardInterrupt) as error:
        report.failures.append({"category": "E", "detail": f"{type(error).__name__}: {error}"})
    print(json.dumps({"environment": environment, **report.result()}, indent=2, sort_keys=True))
    return 1 if report.failures else 0


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, compat.interrupted)
    raise SystemExit(main())
