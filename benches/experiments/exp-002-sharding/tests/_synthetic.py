"""Assemble explicitly synthetic, bounded campaign artifacts without subprocess execution."""

from pathlib import Path

from _support import ENDPOINT, progress, startup_log
from supervisor import DRIVER_SCHEMA, RESULTS_SCHEMA
from supervisor.artifacts import Campaign, publish
from supervisor.configuration import GIB, canonical, default_config, identity
from supervisor.provenance import BUILD_COMMANDS, BUILD_ENVIRONMENT, INHERITED_RUNTIME, runtime_settings
from supervisor.schedule import generate
from supervisor.validation import DATASET, METADATA, invocation, merged_fingerprint

STAMP = "2026-12-13T00:00:00.000+00:00"
DISKS = {role: {"path": f"/synthetic/{role}", "capacity_bytes": 20 * GIB, "available_bytes": 10 * GIB}
         for role in ("output", "repository")}
MEMORY = {"available_bytes": 8 * GIB, "total_bytes": 16 * GIB, "swap_total_bytes": 0, "swap_free_bytes": 0}
SAMPLES = [
    {"elapsed_ms": ms, "disks": DISKS, "memory": MEMORY, "load_1_5_15_minutes": "unavailable",
     "server_sampled_rss_bytes": "unavailable", "driver_sampled_rss_bytes": "unavailable",
     "thermal": dict.fromkeys(("millidegree_celsius", "zone_type", "hwmon_millidegree_celsius",
                               "throttle_event_counts"), "unavailable")}
    for ms in (0, 1)
]
VECTORS = {}
for line in Path(__file__).with_name("synthetic_fingerprints.txt").read_text(encoding="ascii").splitlines():
    if not line.startswith("#"):
        seed, mix, distribution, *fingerprints = line.split()
        VECTORS[int(seed), mix, distribution] = fingerprints


def fingerprints(expected, length):
    if length != 163840:
        raise ValueError("synthetic fingerprint cache is for measure-length streams")
    return VECTORS[expected["seed"], expected["mix"], expected["distribution"]][:expected["clients"]]


def block_count(row):
    block = int(row["block_id"][1:]) - 1
    base = (2, 12, 4, 8, 10)[block]
    shard = row["shards"]
    if row["mix"] == "100/0" and row["distribution"] == "uniform":
        if row["clients"] == 64:
            return {
                1: (2, 12, 4, 8, 10), 4: (3, 12, 6, 8, 20),
                16: (4, 6, 12, 8, 40), 64: (6, 3, 12, 16, 60),
            }[shard][block]
        if row["clients"] == 1 and shard == 64:
            return (1, 2, 1, 8, 5)[block]
    if row["mix"] == "95/5" and shard == 16:
        return 2 * base if row["distribution"] == "uniform" else base // 2
    return base


def measurement_report(row, config, counts=None):
    expected = invocation(row, config, ENDPOINT)
    vectors = fingerprints(expected, 163840)
    ns = 5
    special = (row["seed"], row["clients"], row["mix"], row["shards"]) == (200205, 128, "95/5", 64)
    if special:
        ns = 1024
    if counts is None:
        counts = block_count(row)
    sets = {"100/0": 0, "95/5": 1, "50/50": 10}[row["mix"]] * counts
    gets = 20 * counts - sets
    window = expected["measurement_seconds"]
    clients = []
    total_bins = [[0, 0] for _ in range(window + 5)]
    for client, fingerprint in enumerate(vectors):
        late = int(special and client == 0)
        bins = [[gets - late, sets]] + [[0, 0] for _ in range(window + 4)]
        bins[window] = [late, 0]
        for target, pair in zip(total_bins, bins):
            target[0] += pair[0]
            target[1] += pair[1]
        clients.append({"id": client, "fingerprint": fingerprint, "warmup": progress(0, 0, 163840),
                        "cohort": progress(gets, sets, 163840),
                        "completion": {"in_window": bins[0], "late": bins[window], "per_second": bins}})
    count_get, count_set = gets * len(clients), sets * len(clients)

    def histogram(count):
        index, end = (320, 1039) if special else (5, 5)
        return {"count": count, "sum_ns": ns * count, "min_ns": ns if count else None,
                "max_ns": ns if count else None,
                **{f"p{p}_ns": end if count else None for p in (50, 95, 99)},
                "buckets": [[index, count]] if count else []}

    return {"schema": DRIVER_SCHEMA, "configuration": expected, "status": "valid", "correctness": "verified",
            "errors": 0, "timeouts": 0, "failure": None, "warmup": [0, 0], "cohort": [count_get, count_set],
            "workload": DATASET | {"sequence_length_per_client": 163840, "fingerprint": merged_fingerprint(vectors)},
            "clients": clients,
            "measurement": METADATA | {"per_second": total_bins, "in_window": total_bins[0],
                                       "late": total_bins[window], "latency": {
                                           "all": histogram(count_get + count_set),
                                           "get": histogram(count_get), "set": histogram(count_set)}}}


def inputs(mode):
    config = default_config(mode)
    schedule = generate(config)
    source = {"root": "/synthetic/source", "revision": "a" * 40, "branch": "synthetic-test",
              "upstream_revision": "a" * 40, "ahead": 0, "behind": 0, "clean": True, "changes": [],
              "staged_diff_identity_sha256": "a" * 64, "lockfile_sha256": "a" * 64}
    executables = {role: {"path": f"/synthetic/{role}", "sha256": digest * 64,
                          "size_bytes": 1, "device": 1, "inode": index}
                   for index, (role, digest) in enumerate((("server", "a"), ("driver", "b")), 1)}
    provenance = {"source": source, "executables": executables,
                  "build": {"procedure": BUILD_COMMANDS, "evidence_kind": "synthetic-test",
                            "rustc": "synthetic-test", "cargo": "synthetic-test",
                            "environment_sha256": dict.fromkeys(BUILD_ENVIRONMENT), "target_directory": None},
                  "python": "synthetic-test", "runtime_environment_sha256": dict.fromkeys(INHERITED_RUNTIME),
                  "configuration_sha256": identity(config), "schedule_sha256": identity(schedule),
                  "supervisor_schema": RESULTS_SCHEMA, "driver_schema": DRIVER_SCHEMA}
    boundary = {"utc": STAMP, "disks": DISKS, "memory": MEMORY,
                "source_sha256": identity(source), "executables_sha256": identity(executables)}
    return config, schedule, provenance, boundary


def setup(parent, mode="primary"):
    config, schedule, provenance, boundary = inputs(mode)
    campaign = Campaign.initialize(parent, config, schedule, provenance, {"label": "synthetic-test"})
    return campaign, config, schedule, boundary


def attempt(campaign, config, row, ordinal=1, generation=1, status="valid", change_report=None, counts=None,
            samples=SAMPLES, elapsed_ms=2, launch=None):
    key = {"logical_run_id": row["logical_run_id"], "group_id": row["group_id"],
           "attempt_id": f"a{ordinal:04d}", "generation": generation}
    location = campaign.start(key, row, STAMP)
    report = measurement_report(row, config, counts)
    if change_report is not None:
        change_report(report)
    for filename, content in {
        "driver.stdout": canonical(report), "driver.stderr": b"", "server.stderr": b"",
        "server.stdout": startup_log(41253, row["shards"]) + b"FerriteKV shutdown complete\n",
        "resources.jsonl": b"".join(map(canonical, samples)),
    }.items():
        publish(location / filename, content)
    summary = {field: report[field] for field in ("correctness", "warmup", "cohort")} | {
        "measurement_present": True, "workload_fingerprint": report["workload"]["fingerprint"]}
    outcome = {"schema": RESULTS_SCHEMA, "attempt": key, "status": status,
               "reason": None if status == "valid" else "synthetic resource failure", "prior_result": None,
               "elapsed_ms": elapsed_ms, "server_runtime_environment": runtime_settings(row["shards"], 16),
               "endpoint": ENDPOINT, "effective_shards": row["shards"], "observed_server_tokio_workers": 16,
               "driver_configuration": invocation(row, config, ENDPOINT),
               "processes": {role: {"pid": pid, "terminated": role == "server", "forced": False,
                                    "reaped": True, "returncode": 0}
                             for pid, role in enumerate(("server", "driver"), 100)},
               "output_truncated": dict.fromkeys(("server.stdout", "server.stderr", "driver.stdout",
                                                  "driver.stderr"), False),
               "resource_samples": len(samples), "report_summary": summary if status == "valid" else None,
               "executable_identity_rechecked": True, "ended_utc": STAMP, "performance_eligible": False}
    if launch is not None:
        outcome["launch"] = launch
    campaign.finish(key, outcome)
    return location


def complete(parent, mode="primary"):
    campaign, config, schedule, boundary = setup(parent, mode)
    runs = schedule["runs"]
    campaign.session_start(1, boundary)
    if mode == "primary":
        for row in runs[:2]:
            attempt(campaign, config, row, counts=2000)
        attempt(campaign, config, runs[2], status="resource_invalid")
        campaign.session_end(1, "resource_invalid", "synthetic resource failure", boundary)
        campaign.session_start(2, boundary)
        campaign.replace(runs[0]["group_id"], 1, "synthetic matched group replacement")
    for index, row in enumerate(runs):
        attempt(campaign, config, row,
                ordinal=2 if mode == "primary" and index < 3 else 1,
                generation=2 if mode == "primary" and index < 4 else 1)
    campaign.session_end(2 if mode == "primary" else 1, "valid", None, boundary)
    return campaign
