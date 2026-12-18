"""Fixture construction for deterministic supervisor tests."""

from copy import deepcopy
from pathlib import Path
import sys

EXPERIMENT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(EXPERIMENT))

from supervisor import DRIVER_SCHEMA
from supervisor.configuration import default_config
from supervisor.schedule import generate
from supervisor.validation import DATASET, METADATA, invocation, merged_fingerprint, workload_fingerprints

ENDPOINT = "127.0.0.1:41253"
GOLDEN_MEASURE_CLIENT = "24d05d0a51330011"


def smoke_plan():
    config = default_config("smoke")
    return config, generate(config)


def startup_log(port, shards):
    prefix = "2026-12-13T00:00:00.123456Z  INFO ferrite_kv::server::listener: "
    return (f"{prefix}TCP listener bound address=127.0.0.1:{port}\n"
            f"{prefix}TCP accept loop started address=127.0.0.1:{port} "
            f"max_connections=256 storage_shards={shards}\n").encode("ascii")


def progress(get, sets, length):
    return {"attempted": [get, sets], "successful": [get, sets], "consumed": get + sets,
            "full_cycles": (get + sets) // length, "next_index": (get + sets) % length}


def report(expected):
    smoke = expected["mode"] == "smoke"
    length = 40 if smoke else 163840
    if smoke:
        fingerprints = workload_fingerprints(expected, length)
        sets = {"95/5": 2, "50/50": 20}[expected["mix"]]
        warmup = cohort = (40 - sets, sets)
        completion = measurement = None
    else:
        # Accepted driver README golden vector. Its initial operation is GET.
        fingerprints = [GOLDEN_MEASURE_CLIENT]
        warmup, cohort = (0, 0), (1, 0)
        bins = [[1, 0]] + [[0, 0] for _ in range(expected["measurement_seconds"] + 4)]
        completion = {"in_window": [1, 0], "late": [0, 0], "per_second": bins}
        hist = {"count": 1, "sum_ns": 5, "min_ns": 5, "max_ns": 5, "p50_ns": 5,
                "p95_ns": 5, "p99_ns": 5, "buckets": [[5, 1]]}
        empty = dict.fromkeys(hist)
        empty.update(count=0, sum_ns=0, buckets=[])
        measurement = METADATA | deepcopy(completion) | {
            "latency": {"all": hist, "get": deepcopy(hist), "set": empty}}
    clients = [{"id": i, "fingerprint": fingerprint, "warmup": progress(*warmup, length),
                "cohort": progress(*cohort, length), "completion": deepcopy(completion)}
               for i, fingerprint in enumerate(fingerprints)]
    return {
        "schema": DRIVER_SCHEMA, "configuration": dict(expected), "status": "valid",
        "correctness": "verified", "errors": 0, "timeouts": 0, "failure": None,
        "workload": DATASET | {"fingerprint": merged_fingerprint(fingerprints),
                               "sequence_length_per_client": length},
        "warmup": [count * len(clients) for count in warmup],
        "cohort": [count * len(clients) for count in cohort], "clients": clients,
        "measurement": measurement,
    }


def expected_smoke():
    config, plan = smoke_plan()
    return invocation(plan["runs"][0], config, ENDPOINT)
