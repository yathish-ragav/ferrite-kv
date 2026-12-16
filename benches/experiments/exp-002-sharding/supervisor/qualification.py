"""Immutable qualification inputs. Current execution checks are separate from historical replay."""

from copy import deepcopy
from datetime import datetime, timedelta
import hashlib
import os
from pathlib import Path
import re

from .configuration import GIB, MIB, canonical, default_config, exact, fields, identity, integer, require
from .provenance import BUILD_COMMANDS, BUILD_ENVIRONMENT, environment_digests, git, sha256
from .resources import validate_thermal
from .schedule import generate
from .storage import (ATTEMPT_RESERVE, PREPARATION_COUNT, PREPARATION_RESERVE,
                      SESSION_OPEN_RESERVE, TERMINAL_RESERVE, policy)

SYNTHETIC = "synthetic-test"
REAL = "operator-approved"
PILOT = default_config("pilot")
PRIMARY = default_config("primary")
STORAGE = policy(PILOT["resources"]["planning_evidence_bytes"])
POLICY_V1 = {
    "schema": "exp002-qualification-policy-v1",
    "evaluator": "exp002-evaluator-v1",
    "pilot_configuration_sha256": identity(PILOT),
    "pilot_schedule_sha256": identity(generate(PILOT)),
    "primary_configuration_sha256": identity(PRIMARY),
    "primary_schedule_sha256": identity(generate(PRIMARY)),
    "correctness": "all-14-verified-clean-single-session-no-exclusions",
    "workers": {"max_gain_percent": 5, "repetitions_per_case": 2},
    "window": {"bins": 10, "warmup_min_per_client": 1, "max_iqr_percent": 10,
               "max_half_drift_percent": 10, "max_bin_deviation_percent": 25},
    "late": {"run_per_million": 1000, "campaign_per_million": 500},
    "environment": {"throttle_delta": 0, "frequency_policy": "unchanged",
                    "mains": "online", "max_start_load_percent": 25,
                    "cooldown_ms": 5000, "max_recovery_rise_mc": 5000,
                    "max_sample_gap_ms": 2500, "minimum_attempt_ms": 20000},
    "memory": {"start_bytes": 4 * GIB, "minimum_bytes": 2 * GIB, "swap_bytes": 0},
    "storage": {"retained": STORAGE, "floor_bytes": 3 * GIB, "preferred_primary_bytes": 10 * GIB,
                "attempt_bytes": ATTEMPT_RESERVE, "terminal_bytes": TERMINAL_RESERVE,
                "session_open_bytes": SESSION_OPEN_RESERVE,
                "replacement_runs": 4, "primary_runs": 300, "fixed_bytes": 5 * MIB,
                "per_attempt_metadata_bytes": 32768, "safety_percent": 125,
                "extra_samples": 12, "report_percent": 200},
}


# Only the thermal reduction and its decision diagnostics differ.
POLICY_V2 = deepcopy(POLICY_V1) | {
    "schema": "exp002-qualification-policy-v2",
    "evaluator": "exp002-evaluator-v2",
}
PREPARATION = {
    "schema": "exp002-preparation-policy-v1", "evidence": "exp002-preparation-v1",
    "duration_ms": 120000, "interval_ms": 5000, "count": PREPARATION_COUNT,
    "max_lateness_ms": 1000, "max_gap_ms": 6000, "window": 7, "max_range_mc": 5000,
    "max_launch_ms": 5000, "clock": "monotonic_ns", "baseline": "first-pass-endpoint",
    "launch_elapsed_ms": "collection-end-from-attempt-start-nearest-even",
    "zone_discovery": "complete-paired-type-temp",
    "sensor": "x86_pkg_temp", "counters": "per-path-v2", "controls": "complete-paired-cpufreq-and-mains-stable-online",
    "max_load_percent": 25,
}
POLICY = deepcopy(POLICY_V2) | {
    "schema": "exp002-qualification-policy-v3", "evaluator": "exp002-evaluator-v3",
    "preparation": PREPARATION,
    "storage": POLICY_V2["storage"] | {"preparation_bytes": PREPARATION_RESERVE},
}
DECISION_SCHEMA = {
    POLICY_V1["evaluator"]: "exp002-pilot-decision-v1",
    POLICY_V2["evaluator"]: "exp002-pilot-decision-v2",
    POLICY["evaluator"]: "exp002-pilot-decision-v3",
}


def replay_evaluator(policy_record):
    require(type(policy_record) is dict, "missing qualification policy")
    expected = next((p for p in (POLICY_V1, POLICY_V2, POLICY)
                     if policy_record.get("schema") == p["schema"]), None)
    require(expected is not None, "unknown qualification policy")
    exact(policy_record, expected, "frozen qualification policy")
    return expected["evaluator"]


def digest(value, label, width=64):
    require(type(value) is str and re.fullmatch(rf"[0-9a-f]{{{width}}}", value), f"invalid {label}")


def timestamp(value):
    require(type(value) is str and re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:"
                                               r"[0-9]{2}\.[0-9]{3}\+00:00", value), "invalid record time")
    try:
        when = datetime.fromisoformat(value)
    except ValueError:
        require(False, "invalid record time")
    exact(when.utcoffset(), timedelta(0), "record UTC offset")
    return when


def absolute(value):
    require(type(value) is str and 0 < len(value) <= 4096 and "\0" not in value and
            Path(value).is_absolute() and ".." not in Path(value).parts and str(Path(value)) == value,
            "invalid absolute path")
    return Path(value)


def experiment_digest(root):
    names = git(root, "ls-files", "-z", "--", "examples/exp002.rs",
                "benches/experiments/exp-002-sharding").split(b"\0")
    files = {os.fsdecode(name): sha256(root / os.fsdecode(name)) for name in names if name}
    require("examples/exp002.rs" in files and len(files) > 11, "incomplete experiment sources")
    return identity(files)


def build_record(provenance, experiment, started, completed, kind="release"):
    recipe = provenance["build"]
    hosts = [line[6:] for line in recipe["rustc"].splitlines() if line.startswith("host: ")]
    require(len(hosts) == 1, "missing Rust host target")
    return {"schema": "exp002-build-evidence-v2", "kind": kind, "source": provenance["source"],
            "experiment_sha256": experiment, "executables": provenance["executables"],
            "build": recipe, "target": hosts[0], "started_utc": started,
            "completed_utc": completed, "exit_codes": [0, 0]}


def validate_build(record):
    fields(record, "schema kind source experiment_sha256 executables build target started_utc "
           "completed_utc exit_codes", "build record")
    exact(record["schema"], "exp002-build-evidence-v2", "build schema")
    require(record["kind"] in ("release", SYNTHETIC), "invalid build kind")
    digest(record["experiment_sha256"], "experiment identity")
    exact(record["exit_codes"], [0, 0], "build completion")
    require(timestamp(record["started_utc"]) <= timestamp(record["completed_utc"]), "build chronology")
    source = fields(record["source"], "root revision branch upstream_revision ahead behind clean changes "
                    "staged_diff_identity_sha256 lockfile_sha256", "build source")
    absolute(source["root"])
    digest(source["revision"], "build revision", 40)
    digest(source["lockfile_sha256"], "lockfile")
    exact(source["revision"], source["upstream_revision"], "accepted upstream")
    exact(source["branch"], "m2/command-storage" if record["kind"] == "release" else SYNTHETIC, "branch")
    exact([source[k] for k in ("ahead", "behind", "clean", "changes")], [0, 0, True, []], "clean source")
    exact(source["staged_diff_identity_sha256"], hashlib.sha256(b"").hexdigest(), "empty index diff")
    build = fields(record["build"], "procedure evidence_kind rustc cargo environment_sha256 target_directory",
                   "build context")
    exact(build["procedure"], BUILD_COMMANDS, "build procedure")
    exact(build["evidence_kind"], "recorded-recipe" if record["kind"] == "release" else SYNTHETIC,
          "build provenance class")
    for tool in ("rustc", "cargo"):
        require(type(build[tool]) is str and build[tool].startswith(tool + " ") and
                len(build[tool]) <= 8192, "invalid toolchain version")
    target = absolute(build["target_directory"])
    require(type(record["target"]) is str and re.fullmatch("[a-zA-Z0-9_.-]+", record["target"]),
            "invalid target triple")
    exact([line[6:] for line in build["rustc"].splitlines() if line.startswith("host: ")],
          [record["target"]], "native target")
    env = fields(build["environment_sha256"], " ".join(BUILD_ENVIRONMENT), "build environment")
    for name, value in env.items():
        if value is not None:
            digest(value, name)
    exact(env["CARGO_BUILD_TARGET"], None, "native build target")
    exact(env["CARGO_TARGET_DIR"], environment_digests(["CARGO_TARGET_DIR"],
          {"CARGO_TARGET_DIR": str(target)})["CARGO_TARGET_DIR"], "target directory digest")
    images = fields(record["executables"], "server driver", "build images")
    for role, suffix in (("server", "ferrite-kv"), ("driver", "examples/exp002")):
        image = fields(images[role], "path sha256 size_bytes device inode", "release image")
        exact(image["path"], str(target / "release" / suffix), "release path")
        digest(image["sha256"], "image digest")
        for name in ("size_bytes", "inode", "device"):
            integer(image[name], name, int(name != "device"))
    require(images["server"]["sha256"] != images["driver"]["sha256"], "duplicate images")
    return record


def authorization(build, mode, destination, operator, approved_utc, decision=None):
    """Construct the unique expected record for an explicit approval or compare on replay."""
    validate_build(build)
    require(mode in ("pilot", "primary"), "unknown authorization mode")
    destination = absolute(str(destination))
    plan = generate(PILOT if mode == "pilot" else PRIMARY)
    require(re.fullmatch(plan["plan_id"] + "-[0-9a-f]{32}", destination.name), "campaign identity")
    require(type(operator) is str and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._@-]{0,95}", operator),
            "operator identifier required")
    require(timestamp(approved_utc) >= timestamp(build["completed_utc"]), "approval predates build")
    record = {"schema": f"exp002-{mode}-authorization-v1", "mode": mode,
              "approval": SYNTHETIC if build["kind"] == SYNTHETIC else REAL,
              "operator": operator, "approved_utc": approved_utc, "campaign_id": destination.name,
              "destination": str(destination), "source_revision": build["source"]["revision"],
              "build_sha256": identity(build), "executables": build["executables"],
              "configuration_sha256": plan["configuration_sha256"], "schedule_sha256": identity(plan),
              "policy_sha256": identity(POLICY), "storage_policy": STORAGE}
    if mode == "primary":
        require(type(decision) is dict and decision.get("status") == "PASS" and
                decision.get("eligible_for_primary_approval") is True and build["kind"] == "release" and
                decision.get("evidence_class") == "pilot",
                "primary requires a qualifying real pilot")
        exact(decision.get("schema"), DECISION_SCHEMA[POLICY["evaluator"]], "current decision schema")
        exact(decision.get("evaluator"), POLICY["evaluator"], "current evaluator")
        require(type(decision.get("inputs")) is dict, "missing decision inputs")
        exact(decision["inputs"].get("policy_sha256"), identity(POLICY), "current decision policy")
        require(timestamp(approved_utc) >= timestamp(decision["inputs"]["sealed_utc"]),
                "primary approval predates pilot evidence")
        record.update(decision_sha256=identity(decision), pilot_evidence_sha256=decision["evidence_sha256"],
                      projected_bytes=decision["projection"]["required_bytes"],
                      headroom=POLICY["storage"])
    return record


def binding(build, policy_record, approval):
    exact(policy_record, POLICY, "frozen qualification policy")
    return _checked_binding(build, policy_record, approval)


def _checked_binding(build, policy_record, approval):
    replay_evaluator(policy_record)
    require(type(approval) is dict, "pilot approval required")
    expected = authorization(build, "pilot", approval.get("destination"), approval.get("operator"),
                             approval.get("approved_utc"))
    # The approval envelope is unchanged. Its digest binds the entire versioned policy.
    expected["policy_sha256"] = identity(policy_record)
    exact(approval, expected, "pilot authorization")
    result = {"build": build, "policy": policy_record, "approval": approval}
    require(all(len(canonical(value)) <= 65536 for value in result.values()), "oversized qualification input")
    return result


def validate_binding(manifest, config, schedule):
    bundle = fields(manifest["qualification"], "build policy approval", "pilot qualification binding")
    _checked_binding(bundle["build"], bundle["policy"], bundle["approval"])
    require(type(manifest.get("host")) is dict, "missing pilot host")
    if bundle["policy"]["evaluator"] != POLICY["evaluator"]:
        require("baseline" not in manifest, "unexpected preparation baseline")
    thermal = manifest["host"].get("thermal")
    if bundle["policy"]["evaluator"] == POLICY["evaluator"]:
        exact(manifest.get("baseline"), PREPARATION["baseline"], "preparation baseline")
        fields(manifest["host"], "os kernel architecture os_release cpu_model logical_cpus physical_topology "
               "affinity_cpu_ids byte_order limits cgroups server_workers_requested driver_workers_scheduled",
               "static pilot context")
    elif bundle["policy"]["evaluator"] == POLICY_V2["evaluator"]:
        validate_thermal(thermal, discovery=True)
    else:
        require(type(thermal) is dict and "throttle_discovery" not in thermal, "invalid v1 thermal evidence")
    exact(config, PILOT, "accepted pilot configuration")
    exact(identity(schedule), POLICY["pilot_schedule_sha256"], "accepted pilot schedule")
    exact(manifest.get("storage_policy"), STORAGE, "authorized budget")
    exact(manifest["campaign_id"], bundle["approval"]["campaign_id"], "authorized campaign")
    for name in ("source", "executables", "build"):
        exact(manifest["provenance"][name], bundle["build"][name], f"bound {name}")
    return bundle
