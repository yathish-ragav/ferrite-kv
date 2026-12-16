"""Admission checks for exp002-driver-v1 records."""

from collections import Counter
from contextlib import contextmanager
from contextvars import ContextVar
from functools import lru_cache
import re

from . import DRIVER_SCHEMA
from .configuration import Invalid, U64, exact, fields, integer, require, strict_json
from .schedule import GAMMA, SplitMix64, mix64
from .storage import REPORT_RESERVATION

REPORT_LIMIT = REPORT_RESERVATION
MAX_NS = 5_000_000_000
BUCKETS = 1739
SET_COUNTS = {"100/0": 0, "95/5": 1, "50/50": 10}
FNV_OFFSET = 0xCBF29CE484222325
CLIENT_FIELDS = "id fingerprint warmup cohort completion"
COMPLETION_FIELDS = "in_window late per_second"
METADATA = {
    "timing": "monotonic-parse-v1",
    "window_interval": "[start,deadline)",
    "drain_interval": "[deadline,drain_end)",
    "drain_seconds": 5,
    "histogram_layout": "integer-ns-log64-v1",
    "histogram_bucket_count": BUCKETS,
    "histogram_max_ns": MAX_NS,
}
DATASET = {
    "generator": "splitmix64-block20-v1",
    "fingerprint_algorithm": "fnv1a64-v1",
    "key_count": 32768,
    "key_bytes": 16,
    "value_bytes": 256,
    "logical_payload_bytes": 8912896,
}
PHASES = ("configuration", "runtime", "setup", "client_connect", "prepare_workload",
          "warmup", "cohort", "final_verification", "metrics")
CORRECTNESS_CODES = {
    "invalid_value_variant", "incorrect_value_bytes", "unexpected_dataset_reply",
    "unexpected_workload_reply", "unexpected_control_reply", "additional_response",
    "unexpected_null", "unexpected_error_reply", "unexpected_simple_string",
    "invalid_bulk_length", "unexpected_response_type", "malformed_header", "header_limit",
    "malformed_bulk_terminator", "invalid_integer", "observed_variant_without_acknowledgment",
    "unexpected_final_variant", "variant_forbidden_in_phase", "incomplete_operation_cohort",
    "response_buffer_limit", "incomplete_smoke_cohort",
    "completion_count_mismatch", "histogram_count_mismatch", "histogram_summary_mismatch",
    "histogram_bucket_mismatch",
}


class DriverFailure(Invalid):
    def __init__(self, category, reason):
        super().__init__(reason)
        self.category = category


def invocation(run, config, endpoint):
    mode = "smoke" if config["campaign_mode"] == "smoke" else "measure"
    return {
        "mode": mode, "server": endpoint, "clients": run["clients"],
        "workers": run["driver_workers"], "mix": run["mix"],
        "distribution": run["distribution"], "seed": run["seed"],
        "warmup_seconds": config["warmup_seconds"],
        "measurement_seconds": config["measurement_seconds"],
        "pipeline_depth": 1, "tcp_nodelay": True,
    }


def arguments(expected):
    args = []
    for name in ("server", "clients", "mix", "distribution", "seed", "warmup_seconds",
                 "measurement_seconds", "workers", "mode"):
        args.extend(("--" + name.replace("_", "-"), str(expected[name])))
    return args


def fnv(state, data):
    for byte in data:
        state = ((state ^ byte) * 0x100000001B3) & U64
    return state


_checkpoint = ContextVar("fingerprint_checkpoint", default=None)


@contextmanager
def fingerprint_checks(check):
    """Keep cancellation out of the cache key, including during resume replay."""
    token = _checkpoint.set(check)
    try:
        yield
    finally:
        _checkpoint.reset(token)


@lru_cache(maxsize=4096)
def client_fingerprint(seed, client, mix, distribution, length):
    """Independently reconstruct a driver stream identity from the written contract."""
    client_id = mix64((client + GAMMA) & U64)
    operations = SplitMix64(mix64(seed ^ client_id ^ 0x4F5045524154494F))
    keys = SplitMix64(mix64(seed ^ client_id ^ 0x4B45595354524541))
    count = SET_COUNTS[mix]
    state = fnv(FNV_OFFSET, b"exp002-descriptors-v1\0")
    check = _checkpoint.get()
    for block in range(length // 20):
        if check and block % 256 == 0:
            check()
        for write in operations.shuffle([1] * count + [0] * (20 - count)):
            if distribution == "uniform":
                key = keys.bounded(32768)
            else:
                key = 0 if keys.bounded(5) < 4 else 1 + keys.bounded(32767)
            state = fnv(state, (key | (write << 16)).to_bytes(4, "little"))
    return f"{state:016x}"


def workload_fingerprints(expected, length):
    return [client_fingerprint(expected["seed"], i, expected["mix"],
                               expected["distribution"], length)
            for i in range(expected["clients"])]


def merged_fingerprint(fingerprints):
    state = fnv(FNV_OFFSET, b"exp002-clients-v1\0")
    for fingerprint in fingerprints:
        state = fnv(state, int(fingerprint, 16).to_bytes(8, "little"))
    return f"{state:016x}"


def pair(value, label):
    require(type(value) is list and len(value) == 2, f"{label} must be a GET/SET pair")
    return tuple(integer(item, label) for item in value)


def sum_pairs(pairs):
    get = sets = 0
    for g, s in pairs:
        get += g
        sets += s
    return get, sets


def phase(value, length, sets_per_block, smoke):
    fields(value, "attempted successful consumed full_cycles next_index", "phase")
    counts = pair(value["successful"], "phase successes")
    require(pair(value["attempted"], "phase attempts") == counts, "phase attempts differ from successes")
    consumed = integer(value["consumed"], "consumed")
    require(sum(counts) == consumed, "phase consumption mismatch")
    cycles, next_index = divmod(consumed, length)
    exact(value["full_cycles"], cycles, "full cycles")
    exact(value["next_index"], next_index, "next index")
    if smoke:
        require(counts == (40 - 2 * sets_per_block, 2 * sets_per_block), "wrong smoke counts")
    complete, tail = divmod(consumed, 20)
    base = complete * sets_per_block
    require(base + max(0, tail - (20 - sets_per_block)) <= counts[1]
            <= base + min(tail, sets_per_block), "phase count outside workload mix bounds")
    return counts


def completion(value, duration, cohort):
    in_window = pair(value["in_window"], "within-window completions")
    late = pair(value["late"], "late completions")
    bins = value["per_second"]
    require(type(bins) is list and len(bins) == duration + 5, "incorrect per-second bin count")
    bins = [pair(item, "per-second bin") for item in bins]
    require(sum_pairs((in_window, late)) == cohort, "completion total differs from cohort")
    require(sum_pairs(bins[:duration]) == in_window and sum_pairs(bins[duration:]) == late,
            "per-second bins differ from completion classes")
    return in_window, late, bins


def bounds(index):
    if index < 64:
        return index, index
    width = 1 << (index // 64 - 1)
    low = (64 + index % 64) * width
    return low, min(MAX_NS, low + width - 1)


def histogram(value, expected):
    fields(value, "count sum_ns min_ns max_ns p50_ns p95_ns p99_ns buckets", "histogram")
    count = integer(value["count"], "histogram count")
    require(count == expected, "histogram count mismatch")
    total = integer(value["sum_ns"], "histogram sum")
    raw = value["buckets"]
    require(type(raw) is list and len(raw) <= BUCKETS, "invalid sparse histogram")
    percentiles = [value[f"p{p}_ns"] for p in (50, 95, 99)]
    minimum, maximum = value["min_ns"], value["max_ns"]
    if not count:
        require(total == 0 and not raw and all(v is None for v in (minimum, maximum, *percentiles)),
                "invalid empty histogram")
        return Counter(), total, minimum, maximum

    integer(minimum, "latency minimum", 0, MAX_NS)
    integer(maximum, "latency maximum", minimum, MAX_NS)
    buckets = Counter()
    previous = -1
    for entry in raw:
        index, frequency = pair(entry, "bucket")
        require(previous < index < BUCKETS and frequency > 0, "unordered or zero histogram bucket")
        buckets[index] = frequency
        previous = index
    require(sum(buckets.values()) == count, "histogram bucket count mismatch")
    first, last = next(iter(buckets)), previous
    require(bounds(first)[0] <= minimum <= bounds(first)[1] and
            bounds(last)[0] <= maximum <= bounds(last)[1], "histogram extrema in wrong buckets")
    require(first != last or minimum == maximum or count >= 2, "too few samples for extrema")
    low_sum = high_sum = 0
    ranks = [(p * count + 99) // 100 for p in (50, 95, 99)]
    observed = []
    cumulative = 0
    for index, frequency in buckets.items():
        low, high = bounds(index)
        low, high = max(low, minimum), min(high, maximum)
        low_sum += low * frequency
        high_sum += high * frequency
        cumulative += frequency
        while ranks and ranks[0] <= cumulative:
            observed.append(bounds(index)[1])
            ranks.pop(0)
    # The reported exact extrema must each occur at least once.
    first_high = min(bounds(first)[1], maximum)
    last_low = max(bounds(last)[0], minimum)
    low_sum += maximum - last_low
    high_sum -= first_high - minimum
    require(low_sum <= total <= high_sum, "histogram sum outside feasible extrema and buckets")
    for reported, calculated in zip(percentiles, observed):
        exact(reported, calculated, "histogram nearest-rank endpoint")
    return buckets, total, minimum, maximum


def measurement(data, duration, cohort, clients):
    fields(data, " ".join(METADATA) + " " + COMPLETION_FIELDS + " latency", "measurement")
    for key, expected in METADATA.items():
        exact(data[key], expected, key)
    inside, late, bins = completion(data, duration, cohort)
    require(sum(inside) > 0, "no successful in-window completions")
    require(inside == sum_pairs(entry[0] for entry in clients) and
            late == sum_pairs(entry[1] for entry in clients), "client completion totals mismatch")
    for i, item in enumerate(bins):
        require(item == sum_pairs(entry[2][i] for entry in clients), "client per-second total mismatch")
    latency = fields(data["latency"], "all get set", "latency")
    all_ops, get, sets = (histogram(latency[key], count)
                         for key, count in zip(("all", "get", "set"), (sum(cohort), *cohort)))
    require(all_ops[0] == get[0] + sets[0] and all_ops[1] == get[1] + sets[1],
            "aggregate histogram buckets or sum mismatch")
    populated = [item for item in (get, sets) if item[2] is not None]
    require(all_ops[2] == min(item[2] for item in populated) and
            all_ops[3] == max(item[3] for item in populated), "aggregate histogram extrema mismatch")


def invalid_report(record, expected, returncode):
    exact(record["correctness"], "unverified", "invalid correctness")
    require(returncode > 0, "invalid report without a normal nonzero exit")
    for name in ("workload", "warmup", "cohort", "clients", "measurement"):
        require(record[name] is None, f"invalid report contains {name}")
    errors, timeouts = (integer(record[key], key, 0, 1) for key in ("errors", "timeouts"))
    require(errors + timeouts == 1, "invalid fault counters")
    failure = fields(record["failure"], "phase code cleanup_complete client_id operation "
                     "key_index write_attempted", "failure")
    stage, code = failure["phase"], failure["code"]
    require(stage in PHASES, "unknown failure phase")
    require(type(code) is str and re.fullmatch(r"[a-z][a-z0-9_]{0,95}", code),
            "malformed driver failure code")
    require(type(failure["cleanup_complete"]) is bool, "invalid driver cleanup flag")
    require(failure["operation"] in (None, "get", "set"), "invalid failed operation")
    if failure["client_id"] is not None:
        integer(failure["client_id"], "failed client", 0, expected["clients"] - 1)
    if failure["key_index"] is not None:
        integer(failure["key_index"], "failed key", 0, 32767)
    require(failure["write_attempted"] is None or type(failure["write_attempted"]) is bool,
            "invalid write attempt flag")
    if stage == "configuration":
        exact(record["configuration"], None, "failed CLI configuration")
    else:
        check_configuration(record["configuration"], expected)
    if not failure["cleanup_complete"]:
        category = "cleanup_failure"
    elif timeouts:
        category = "timeout"
    elif code in CORRECTNESS_CODES or stage == "metrics":
        category = "correctness_failure"
    else:
        category = "execution_failure"
    raise DriverFailure(category, f"driver {stage}: {code} (exit {returncode})")


def check_configuration(configuration, expected):
    fields(configuration, " ".join(expected), "driver configuration")
    for name, value in expected.items():
        exact(configuration[name], value, f"driver configuration {name}")


def validate_report(output, returncode, expected, expected_fingerprints=None):
    if not output and returncode:
        raise DriverFailure("execution_failure", f"driver exited {returncode} without a report")
    require(0 < len(output) <= REPORT_LIMIT and output.endswith(b"\n") and
            output.count(b"\n") == 1 and output.startswith(b"{") and output.endswith(b"}\n"),
            "driver stdout must contain exactly one LF-terminated JSON object")
    record = fields(strict_json(output), "schema configuration status correctness errors timeouts "
                    "failure workload warmup cohort clients measurement", "driver record")
    exact(record["schema"], DRIVER_SCHEMA, "driver schema")
    if record["status"] == "invalid":
        invalid_report(record, expected, returncode)
    exact(record["status"], "valid", "driver status")
    require(returncode == 0, "valid driver status with a nonzero exit")
    check_configuration(record["configuration"], expected)
    exact(record["correctness"], "verified", "driver correctness")
    exact(record["errors"], 0, "driver errors")
    exact(record["timeouts"], 0, "driver timeouts")
    exact(record["failure"], None, "valid driver failure field")

    smoke = expected["mode"] == "smoke"
    length = 40 if smoke else 163840
    workload = fields(record["workload"], " ".join(DATASET) + " fingerprint sequence_length_per_client",
                      "workload")
    for name, value in DATASET.items():
        exact(workload[name], value, name)
    exact(workload["sequence_length_per_client"], length, "workload length")
    clients = record["clients"]
    require(type(clients) is list and len(clients) == expected["clients"], "wrong client count")
    if expected_fingerprints is None:
        expected_fingerprints = workload_fingerprints(expected, length)
    require(len(expected_fingerprints) == len(clients), "wrong expected fingerprint count")
    exact(workload["fingerprint"], merged_fingerprint(expected_fingerprints), "run fingerprint")
    warmups, cohorts, completions = [], [], []
    for client_id, client in enumerate(clients):
        fields(client, CLIENT_FIELDS, "client")
        exact(client["id"], client_id, "client order")
        exact(client["fingerprint"], expected_fingerprints[client_id], "client fingerprint")
        sets = SET_COUNTS[expected["mix"]]
        warmups.append(phase(client["warmup"], length, sets, smoke))
        cohort = phase(client["cohort"], length, sets, smoke)
        cohorts.append(cohort)
        if smoke:
            exact(client["completion"], None, "smoke client completion")
        else:
            data = fields(client["completion"], COMPLETION_FIELDS, "client completion")
            completions.append(completion(data, expected["measurement_seconds"], cohort))
    warmup, cohort = pair(record["warmup"], "warmup"), pair(record["cohort"], "cohort")
    require(sum(warmup) <= U64 and sum(cohort) <= U64, "total operation count overflow")
    require(warmup == sum_pairs(warmups) and cohort == sum_pairs(cohorts),
            "client counts differ from root phase totals")
    if smoke:
        exact(record["measurement"], None, "smoke measurement")
    else:
        measurement(record["measurement"], expected["measurement_seconds"], cohort, completions)
    return record
