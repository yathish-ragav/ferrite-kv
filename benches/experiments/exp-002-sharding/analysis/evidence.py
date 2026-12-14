"""Snapshot a campaign through the supervisor's sealed replay boundary."""

from dataclasses import dataclass
from datetime import datetime, timedelta
from pathlib import Path
import re

from supervisor.artifacts import Campaign, document, records
from supervisor.configuration import exact, fields, identity, integer, read_json, require
from supervisor.provenance import (BUILD_COMMANDS, BUILD_ENVIRONMENT, INHERITED_RUNTIME,
                                   sha256, verify_executables)
from supervisor.qualification import POLICY
from supervisor.resources import validate_thermal
from supervisor.storage import inventory, retained
from supervisor.validation import REPORT_LIMIT, invocation

from .statistics import run_metrics
from .qualification import Observations

SYNTHETIC = "synthetic-test"
HEX = re.compile(r"[0-9a-f]+")


@dataclass
class Snapshot:
    manifest: dict
    config: dict
    validation: dict
    exclusions: dict
    runs: list
    clients: list
    seconds: list
    pilot: list
    active: list
    observations: Observations | None


def digest(value, label, lengths=(64,)):
    require(type(value) is str and len(value) in lengths and HEX.fullmatch(value), f"invalid {label}")


def nonempty(value, label):
    require(type(value) is str and value.strip(), f"invalid {label}")


def utc(value):
    nonempty(value, "UTC timestamp")
    when = datetime.fromisoformat(value)
    exact(when.utcoffset(), timedelta(0), "UTC offset")
    return when


def provenance(manifest):
    recorded = manifest["provenance"]
    source, build = recorded["source"], recorded["build"]
    for label in ("revision", "upstream_revision"):
        digest(source[label], label, (40, 64))
    for label in ("staged_diff_identity_sha256", "lockfile_sha256"):
        digest(source[label], label)
    nonempty(source["root"], "source root")
    require(Path(source["root"]).is_absolute(), "source root must be absolute")
    nonempty(source["branch"], "source branch")
    for key in ("ahead", "behind"):
        integer(source[key], key)
    exact(source["revision"] == source["upstream_revision"],
          source["ahead"] == source["behind"] == 0, "source divergence")
    require(type(source["changes"]) is list, "invalid source changes")
    exact(source["clean"], not source["changes"], "source cleanliness")
    paths = set()
    for item in source["changes"]:
        fields(item, "status path type sha256", "source change")
        nonempty(item["path"], "source path")
        path = Path(item["path"])
        require(not path.is_absolute() and ".." not in path.parts and path not in paths,
                "invalid or duplicate source change path")
        paths.add(path)
        require(type(item["status"]) is str and len(item["status"]) == 2, "invalid Git status")
        if item["type"] == "missing":
            exact(item["sha256"], None, "missing source digest")
        else:
            require(item["type"] in ("regular", "symlink"), "invalid source change kind")
            digest(item["sha256"], "source change digest")
    require(build["evidence_kind"] in ("recorded-recipe", SYNTHETIC), "unknown build evidence kind")
    synthetic = build["evidence_kind"] == SYNTHETIC
    if manifest["campaign_mode"] != "smoke" and not synthetic:
        exact(source["clean"], True, "timed source cleanliness")
    exact(build["procedure"], BUILD_COMMANDS, "recorded build recipe")
    for key in ("rustc", "cargo"):
        nonempty(build[key], key)
    nonempty(recorded["python"], "Python version")
    require(build["target_directory"] is None or type(build["target_directory"]) is str,
            "invalid recorded target directory")
    for value, keys in ((build["environment_sha256"], BUILD_ENVIRONMENT),
                        (recorded["runtime_environment_sha256"], INHERITED_RUNTIME)):
        for entry in fields(value, " ".join(keys), "environment digests").values():
            if entry is not None:
                digest(entry, "environment digest")
    images = recorded["executables"]
    for image in images.values():
        integer(image["size_bytes"], "executable size", 1)
    require(images["server"]["sha256"] != images["driver"]["sha256"],
            "server and driver executable bytes coincide")
    host = manifest["host"]
    if not synthetic or "qualification" in manifest:
        extra = " platform_profile" if "qualification" in manifest else ""
        fields(host, "os kernel architecture os_release cpu_model logical_cpus physical_topology "
               "affinity_cpu_ids byte_order frequency_policy disks memory power_supply thermal "
               "load_1_5_15_minutes limits cgroups server_workers_requested driver_workers_scheduled" + extra,
               "host provenance")
        observe_resources(host["disks"], host["memory"])
    else:
        exact(host, {"label": SYNTHETIC}, "synthetic host label")
    return synthetic


def observed_bytes(value, label):
    if value != "unavailable":
        integer(value, label)


def observe_resources(disks, memory):
    require(type(disks) is dict and {"output", "repository"} <= disks.keys() <=
            {"output", "repository", "build_target"}, "invalid disk observations")
    for sample in disks.values():
        fields(sample, "path capacity_bytes available_bytes", "disk observation")
        nonempty(sample["path"], "disk path")
        require(Path(sample["path"]).is_absolute(), "disk observation path must be absolute")
        for key in ("capacity_bytes", "available_bytes"):
            observed_bytes(sample[key], key)
        if type(sample["capacity_bytes"]) is int and type(sample["available_bytes"]) is int:
            require(sample["available_bytes"] <= sample["capacity_bytes"], "inconsistent disk capacity")
    fields(memory, "total_bytes available_bytes swap_total_bytes swap_free_bytes", "memory observation")
    for key, value in memory.items():
        observed_bytes(value, key)


def verify_boundary(boundary, manifest):
    extension = " storage_policy_sha256" if "storage_policy" in manifest else ""
    if "qualification" in manifest:
        extension += " qualification_sha256"
    fields(boundary, "utc disks memory source_sha256 executables_sha256" + extension, "session boundary")
    for key in ("source", "executables"):
        exact(boundary[f"{key}_sha256"], identity(manifest["provenance"][key]), f"boundary {key}")
    utc(boundary["utc"])
    observe_resources(boundary["disks"], boundary["memory"])


def telemetry(path, bound=False, discovery=False):
    extension = " controls cooldown_ms" if bound else ""
    previous = -1
    for sample in records(path / "resources.jsonl"):
        fields(sample, "elapsed_ms disks memory server_sampled_rss_bytes driver_sampled_rss_bytes "
               "thermal load_1_5_15_minutes" + extension, "telemetry sample")
        previous = integer(sample["elapsed_ms"], "telemetry milliseconds", previous)
        require(previous >= 0, "negative telemetry time")
        if bound and sample["cooldown_ms"] is not None:
            integer(sample["cooldown_ms"], "cooldown duration", 0, previous)
        observe_resources(sample["disks"], sample["memory"])
        for role in ("server", "driver"):
            observed_bytes(sample[f"{role}_sampled_rss_bytes"], "sampled RSS")
        validate_thermal(sample["thermal"], discovery)
        yield sample


def verify_outcome(outcome, row, config):
    if outcome["status"] != "valid":
        nonempty(outcome["reason"], "failed attempt reason")
    require(type(outcome["executable_identity_rechecked"]) is bool, "invalid executable recheck flag")
    endpoint = outcome["endpoint"]
    if endpoint is not None:
        require(type(endpoint) is str and re.fullmatch(r"127\.0\.0\.1:[1-9][0-9]{0,4}", endpoint)
                and int(endpoint.split(":")[1]) <= 65535, "invalid observed attempt endpoint")
    exact(outcome["effective_shards"], row["shards"] if endpoint else None, "observed shards")
    if outcome["driver_configuration"] is not None:
        require(endpoint is not None, "driver invocation without observed endpoint")
        exact(outcome["driver_configuration"], invocation(row, config, endpoint), "attempt driver invocation")
    processes = outcome["processes"]
    require(type(processes) is dict and set(processes) <= {"server", "driver"} and
            ("driver" not in processes or ("server" in processes and outcome["driver_configuration"] is not None)),
            "inconsistent owned processes")
    for process in processes.values():
        fields(process, "pid terminated forced reaped returncode", "process outcome")
        integer(process["pid"], "owned PID", 1)
        require(all(type(process[flag]) is bool for flag in ("terminated", "forced", "reaped")),
                "invalid owned process flags")
        if process["reaped"]:
            integer(process["returncode"], "owned process returncode", -(1 << 31), (1 << 31) - 1)
        else:
            exact(process["returncode"], None, "unreaped returncode")
    if outcome["status"] not in ("cleanup_failure", "provenance_mismatch"):
        require(all(not process["forced"] and process["reaped"] for process in processes.values()),
                "attempt status contradicts process cleanup")


def pilot_resources(samples, raw_bytes):
    keys = ("server_sampled_rss_bytes", "driver_sampled_rss_bytes", "available_memory_bytes",
            "available_output_disk_bytes")
    observations = {key: [] for key in keys}
    thermal = {}
    discovery_counts = {}
    count = 0
    for sample in samples:
        count += 1
        for key, value in zip(keys, (
                sample[keys[0]], sample[keys[1]], sample["memory"]["available_bytes"],
                sample["disks"]["output"]["available_bytes"])):
            if type(value) is int:
                observations[key].append(value)
        if "throttle_discovery" in sample["thermal"]:
            state = sample["thermal"]["throttle_discovery"]
            discovery_counts[state] = discovery_counts.get(state, 0) + 1
        for kind, sensors in sample["thermal"].items():
            if kind == "zone_type" or type(sensors) is not dict:
                continue
            for name, value in sensors.items():
                if len(value) > 20 or re.fullmatch(r"-?[0-9]+", value) is None:
                    continue
                value = int(value)
                sensor = thermal.setdefault(kind, {}).setdefault(name, {
                    "first": value, "last": value, "min": value, "max": value, "samples": 0})
                sensor["last"] = value
                sensor["samples"] += 1
                sensor["min"] = min(sensor["min"], value)
                sensor["max"] = max(sensor["max"], value)
    extra = {"throttle_discovery_counts": discovery_counts} if discovery_counts else {}
    return {**extra, "resource_samples": count, "raw_bytes": raw_bytes,
            "resource_extrema": {key: {"min": min(values), "max": max(values)} if values else None
                                 for key, values in observations.items()},
            "thermal_observed_extrema": thermal}


def tree_signature(entries):
    return {path: (info.st_dev, info.st_ino, info.st_mode, info.st_size,
                   info.st_mtime_ns, info.st_ctime_ns, info.st_nlink)
            for path, info in entries.items()}


def load(path, verify_current=False):
    """Replay under a shared lock, then derive only from checked active reports."""
    path = path.resolve(strict=True)
    campaign = Campaign(path)
    with campaign.lock(shared=True):
        before = inventory(path)
        config, schedule, manifest = campaign.read_frozen()
        synthetic = provenance(manifest)
        if verify_current:
            verify_executables(manifest["provenance"]["executables"])
        used = retained(before)
        storage = manifest.get("storage_policy")
        if storage is not None:
            require(used.logical_bytes <= storage["budget_bytes"], "campaign retained evidence exceeds its budget")
        mode = config["campaign_mode"]
        if not synthetic:
            exact(manifest["host"]["server_workers_requested"], config["server_workers"], "host workers")
            exact(manifest["host"]["driver_workers_scheduled"],
                  sorted({row["driver_workers"] for row in schedule["runs"]}), "host scheduled driver workers")
        attempts = []
        bound = "qualification" in manifest
        observations = Observations(manifest["host"], manifest["qualification"]["policy"]) if bound else None
        discovery = bound and observations.evaluator == POLICY["evaluator"]
        if bound:
            observations.chronology(utc(manifest["qualification"]["approval"]["approved_utc"]))

        def verified_samples(location, outcome, report):
            for sample in telemetry(location, bound, discovery):
                require(sample["elapsed_ms"] <= outcome["elapsed_ms"], "telemetry outside the attempt")
                if report is not None:
                    floor = config["resources"]["disk_floor_bytes"]
                    require(all(type(disk["available_bytes"]) is int and disk["available_bytes"] >= floor
                                for disk in sample["disks"].values()),
                            "accepted telemetry contradicts the disk floor")
                    floor = config["resources"]["minimum_available_memory_bytes"]
                    available = sample["memory"]["available_bytes"]
                    require(floor is None or (type(available) is int and available >= floor),
                            "accepted telemetry contradicts the memory floor")
                yield sample

        def observe(location, row, attempt, outcome, report):
            start = utc(document(location / "metadata.json")["started_utc"])
            end = utc(outcome["ended_utc"])
            verify_outcome(outcome, row, config)
            samples = verified_samples(location, outcome, report)
            if bound:
                observations.chronology(start, end)
                observations.attempt(attempt, samples, campaign.raw_sizes(location),
                                     report is not None, outcome["elapsed_ms"])
            else:
                for _ in samples:
                    pass
            attempts.append(attempt | {"status": outcome["status"], "reason": outcome["reason"],
                                       "prior_result": outcome["prior_result"]})

        def observe_boundary(item):
            verify_boundary(item, manifest)
            if observations is not None:
                observations.boundary(item)

        history = campaign.replay(schedule, config, observe_attempt=observe, observe_boundary=observe_boundary)
        missing = [row["logical_run_id"] for row in history.remaining()]
        complete = not missing and history.final_status == "valid"
        active = {}
        exclusions = []
        for attempt in attempts:
            logical = attempt["logical_run_id"]
            superseded = attempt["generation"] != history.current_generation(attempt["group_id"])
            if attempt["status"] != "valid" or superseded:
                exclusions.append(attempt | {"superseded": superseded})
            else:
                require(logical not in active, "duplicate active logical run")
                active[logical] = attempt
        require(len(active) + len(missing) == len(schedule["runs"]), "inconsistent active run cardinality")

        # A real primary snapshot has no qualified format under results-v1.
        # Retain diagnostic validation for such evidence without estimating effects.
        eligible_metrics = (mode == "pilot" or (mode == "primary" and synthetic)) and complete
        runs, clients, seconds, pilot = [], [], [], []
        if eligible_metrics:
            for row in schedule["runs"]:
                attempt = active[row["logical_run_id"]]
                location = campaign.attempt_path(attempt)
                report = read_json(location / "driver.stdout", REPORT_LIMIT)
                result, client_rows, second_rows = run_metrics(row, attempt, report)
                runs.append(result)
                keys = {name: result[name] for name in ("logical_run_id", "generation", "attempt_id")}
                clients.extend(keys | client for client in client_rows)
                seconds.extend(keys | second for second in second_rows)
                if mode == "pilot":
                    pilot.append(keys | {"warmup_get": report["warmup"][0], "warmup_set": report["warmup"][1]} |
                                 pilot_resources(telemetry(location, bound, discovery), campaign.raw_sizes(location)))

        supersessions = [event["data"] for event in records(campaign.events)
                         if event["kind"] == "group_superseded"]
        hashes = {"frozen": sha256(path / "SHA256SUMS"), "events": sha256(campaign.events),
                  "runs": sha256(campaign.runs),
                  "seals": {item.name: sha256(item) for item in sorted(campaign.seals.iterdir())}}
        require(tree_signature(before) == tree_signature(inventory(path)), "source campaign changed during analysis")
        classification = SYNTHETIC if synthetic else {"smoke": "correctness-only-smoke",
                                                       "pilot": "pilot-diagnostic",
                                                       "primary": "unqualified-primary"}[mode]
        validation = {"campaign_id": manifest["campaign_id"], "mode": mode, "classification": classification,
                      "complete": complete, "primary_performance_eligible": False, "sessions": history.session,
                      "terminal_status": history.final_status, "active_logical_runs": len(active),
                      "missing_logical_runs": missing, "active_generations": history.generation,
                      "storage_policy": storage, "retained_logical_bytes": used.logical_bytes,
                      "current_executable_identity_verified": verify_current, "hashes": hashes}
        return Snapshot(manifest, config, validation, {"attempts": exclusions, "supersessions": supersessions},
                        runs, clients, seconds, pilot,
                        [{key: item[key] for key in ("logical_run_id", "group_id", "generation", "attempt_id")}
                         for item in active.values()], observations)
