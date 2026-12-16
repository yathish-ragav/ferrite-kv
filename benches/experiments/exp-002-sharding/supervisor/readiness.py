"""Shared live and replay checks for passive pilot observations."""

from fractions import Fraction
from pathlib import Path
import re
import time

from .configuration import exact, fields, identity, integer, require
from .qualification import POLICY, PREPARATION, digest
from .resources import (UNAVAILABLE, controls, environment, observe_resources,
                        platform_profile, validate_thermal)

PASS, FAIL, UNCERTAIN = "PASS", "FAIL", "INCONCLUSIVE"


def combine(statuses):
    if FAIL in statuses:
        return FAIL
    return UNCERTAIN if UNCERTAIN in statuses else PASS


def check(condition):
    return PASS if condition else FAIL


class ThermalCounters:
    """V2 compares each path with its own baseline and last readable endpoint."""

    def __init__(self, thermal, *, zones=False):
        self.zones = zones
        self.diagnostics = {
            "max_baseline_delta": None, "max_adjacent_increase": None, "max_gap_increase": None,
            "resets": 0, "missing_paths": 0, "unreadable_paths": 0, "unexpected_paths": 0,
            "unavailable_maps": 0, "truncated_maps": 0, "unknown_maps": 0,
        }
        self.incomplete = False
        baseline = self.read(thermal)
        self.expected = frozenset(baseline)
        self.initial = {path: value for path, value in baseline.items() if value is not None}
        self.last = self.initial.copy()
        self.adjacent = set(self.initial)
        if not baseline or len(self.initial) != len(baseline):
            self.incomplete = True
        self.increased = False

    def read(self, thermal):
        validate_thermal(thermal, discovery=True, zones=self.zones)
        discovery = thermal["throttle_discovery"]
        if discovery != "complete":
            self.diagnostics[discovery + "_maps"] += 1
            self.incomplete = True
        counts = thermal["throttle_event_counts"]
        if counts == {} or counts == UNAVAILABLE:
            self.diagnostics["unavailable_maps"] += 1
            return {}
        values = {}
        for path, raw in counts.items():
            require(type(path) is str and path.strip(), "invalid thermal counter path")
            if type(raw) is str and re.fullmatch("[0-9]{1,20}", raw):
                values[path] = int(raw)
            else:
                values[path] = None
                self.diagnostics["unreadable_paths"] += 1
        return values

    def maximum(self, name, difference):
        self.diagnostics[name] = max(self.diagnostics[name] or 0, difference)

    def missing_attempt(self):
        self.adjacent.clear()
        self.incomplete = True

    def observe(self, thermal):
        values = self.read(thermal)
        self.diagnostics["missing_paths"] += len(self.expected - values.keys())
        self.diagnostics["unexpected_paths"] += len(values.keys() - self.expected)
        if values.keys() != self.expected or None in values.values():
            self.incomplete = True
        readable = set()
        for path, value in values.items():
            if value is None:
                continue
            readable.add(path)
            if path in self.initial:
                self.maximum("max_baseline_delta", value - self.initial[path])
            if path in self.last:
                difference = value - self.last[path]
                key = "max_adjacent_increase" if path in self.adjacent else "max_gap_increase"
                self.maximum(key, difference)
                if difference < 0:
                    self.diagnostics["resets"] += 1
                    self.incomplete = True
                elif difference > POLICY["environment"]["throttle_delta"]:
                    self.increased = True
            # A reset starts a new comparison without replacing the original baseline.
            self.last[path] = value
        self.adjacent = readable


def package_temperature(thermal):
    zones = thermal.get("zone_type")
    temperatures = thermal.get("millidegree_celsius")
    if not isinstance(zones, dict) or not isinstance(temperatures, dict):
        return None
    # Only the v3 grammar carries a zone inventory. Keep legacy reduction intact.
    if "zone_discovery" in thermal:
        if thermal["zone_discovery"] != "complete" or len(zones) != len(temperatures):
            return None
        for path, name in zones.items():
            source = Path(path)
            if (not source.is_absolute() or source.name != "type" or str(source) != path
                    or not name.strip() or name != name.strip() or name == UNAVAILABLE
                    or not name.isascii() or not name.isprintable()):
                return None
            value = temperatures.get(str(source.with_name("temp")), "")
            if not re.fullmatch("-?[0-9]+", value):
                return None
    readings = [temperatures.get(str(Path(path).with_name("temp")))
                for path, name in zones.items() if name == "x86_pkg_temp" and Path(path).name]
    if len(readings) != 1 or not isinstance(readings[0], str) or not re.fullmatch("[0-9]{1,6}", readings[0]):
        return None
    return int(readings[0])


def validate_controls(current, discovery):
    extension = " frequency_discovery power_discovery" if discovery else ""
    fields(current, "frequency_sha256 mains platform_profile" + extension, "pilot controls")
    if discovery:
        for key, result in (("frequency_discovery", "frequency_sha256"), ("power_discovery", "mains")):
            require(current[key] in ("complete", "truncated", "unknown"), "invalid control discovery")
            require(current[key] == "complete" or current[result] == UNAVAILABLE,
                    "inconsistent control discovery")


def control_status(current, reference, *, discovery=False):
    validate_controls(current, discovery)
    states = []
    for key in ("frequency_sha256", "mains", "platform_profile"):
        value = current[key]
        require(type(value) is str and 0 < len(value) <= 4096, "invalid control sample")
        if value == UNAVAILABLE:
            states.append(UNCERTAIN)
        elif key == "mains":
            require(value in ("online", "offline"), "invalid mains state")
            states.append(check(value == POLICY["environment"]["mains"]))
        else:
            if key == "frequency_sha256":
                digest(value, "frequency policy digest")
            states.append(UNCERTAIN if reference[key] == UNAVAILABLE else check(value == reference[key]))
    return combine(states)


def resource_status(sample, start=False):
    memory = sample["memory"]
    available, swap = memory["available_bytes"], memory["swap_total_bytes"]
    threshold = POLICY["memory"]["start_bytes" if start else "minimum_bytes"]
    states = [UNCERTAIN if available == UNAVAILABLE else check(available >= threshold),
              UNCERTAIN if swap == UNAVAILABLE else check(swap == POLICY["memory"]["swap_bytes"])]
    disks = [disk["available_bytes"] for disk in sample["disks"].values()]
    disk = combine([UNCERTAIN if free == UNAVAILABLE else check(free >= POLICY["storage"]["floor_bytes"])
                    for free in disks])
    return combine(states), disk


def background(host):
    load, affinity = host["load_1_5_15_minutes"], host["affinity_cpu_ids"]
    if not isinstance(load, list) or not isinstance(affinity, list) or not affinity or len(load) != 3:
        return UNCERTAIN
    require(all(type(cpu) is int and cpu >= 0 for cpu in affinity) and len(set(affinity)) == len(affinity),
            "invalid CPU affinity")
    if type(load[0]) is not str or not re.fullmatch(r"[0-9]{1,12}\.[0-9]{3}", load[0]):
        return UNCERTAIN
    return check(Fraction(load[0]) * 100 <= len(affinity) * POLICY["environment"]["max_start_load_percent"])


NS = 1_000_000
COUNT = PREPARATION["count"]
INTERRUPTIONS = ("interrupted", "resource_invalid", "storage_suspended", "provenance_mismatch",
                 "execution_failure")
DENIED = {FAIL: "readiness_failed", UNCERTAIN: "readiness_inconclusive"}


def collect(paths):
    return environment(paths) | {"platform_profile": platform_profile() or UNAVAILABLE}


def timing(rows):
    """Check even a partial prefix. Never round an out-of-budget nanosecond down."""
    previous = None
    valid = True
    for index, row in enumerate(rows):
        fields(row, "target_ms start_ns end_ns observation", "preparation sample")
        target = index * PREPARATION["interval_ms"]
        exact(row["target_ms"], target, "scheduled observation")
        start = integer(row["start_ns"], "collection start")
        end = integer(row["end_ns"], "collection completion")
        deadline = rows[0]["start_ns"] + target * NS
        if not deadline <= start <= end <= deadline + PREPARATION["max_lateness_ms"] * NS:
            valid = False
        if previous is not None and not (previous <= start and end - previous <= PREPARATION["max_gap_ms"] * NS):
            valid = False
        previous = end
    return valid


def scheduled(observe, poll, clock=time.monotonic_ns, sleep=time.sleep):
    poll()
    origin = clock()
    for index in range(COUNT):
        target = index * PREPARATION["interval_ms"]
        deadline = origin + target * NS
        start = origin
        if index:
            while True:
                poll()
                start = clock()
                if start >= deadline:
                    break
                sleep(min(0.2, (deadline - start) / 1_000_000_000))
            if start > deadline + PREPARATION["max_lateness_ms"] * NS:
                return
        reading = observe()
        end = clock()
        yield {"target_ms": target, "start_ns": start, "end_ns": end, "observation": reading}
        if end < start or end > deadline + PREPARATION["max_lateness_ms"] * NS:
            return


def reading_controls(item):
    return controls(item["frequency_policy"], item["power_supply"], item["platform_profile"])


def sensor(thermal):
    zones = thermal["zone_type"]
    if package_temperature(thermal) is None:
        return None
    return next(path for path, name in zones.items() if name == PREPARATION["sensor"] and Path(path).name)


def temperature_window(rows, extra=None):
    values = [package_temperature(row["observation"]["thermal"])
              for row in rows[COUNT - PREPARATION["window"]:]]
    if extra is not None:
        values.append(package_temperature(extra))
    known = [value for value in values if value is not None]
    if known and max(known) - min(known) > PREPARATION["max_range_mc"]:
        return FAIL
    return PASS if len(known) == len(values) and len(rows) == COUNT else UNCERTAIN


def readiness(rows, host):
    require(len(rows) <= COUNT, "too many preparation observations")
    states = [PASS if timing(rows) and len(rows) == COUNT else UNCERTAIN]
    reference = {}
    sensors = set()
    counters = None
    for index, row in enumerate(rows):
        item = fields(row["observation"], "thermal frequency_policy power_supply platform_profile "
                      "disks memory load_1_5_15_minutes", "preparation observation")
        load = item["load_1_5_15_minutes"]
        require(load == UNAVAILABLE or (type(load) is list and len(load) == 3 and
                all(type(value) is str and re.fullmatch(r"[0-9]{1,12}\.[0-9]{3}", value) for value in load)),
                "invalid load observation")
        observe_resources(item["disks"], item["memory"])
        states.extend(resource_status(item, index in (0, COUNT - 1)))
        if index:
            require(item["disks"].keys() == rows[0]["observation"]["disks"].keys(), "disk set changed")
        thermal = item["thermal"]
        if counters is None:
            counters = ThermalCounters(thermal, zones=True)
        else:
            counters.observe(thermal)
        sensors.add(sensor(thermal))
        current = reading_controls(item)
        for key, value in current.items():
            if reference.get(key, UNAVAILABLE) == UNAVAILABLE:
                reference[key] = value
        states.append(control_status(current, reference, discovery=True))
        if index == COUNT - 1:
            cpus = host["logical_cpus"]
            if type(cpus) is int and cpus > 0 and load != UNAVAILABLE:
                states.append(check(Fraction(load[0]) * 100 <= cpus * PREPARATION["max_load_percent"]))
            else:
                states.append(UNCERTAIN)
    if counters is None or counters.incomplete or None in sensors:
        states.append(UNCERTAIN)
    if (counters and counters.increased) or len(sensors - {None}) > 1:
        states.append(FAIL)
    states.append(temperature_window(rows))
    return combine(states)


def preparation_record(manifest, session, rows, interruption=None):
    require(interruption is None or interruption in INTERRUPTIONS, "unknown preparation interruption")
    bundle = manifest["qualification"]
    provenance = manifest["provenance"]
    return {"schema": PREPARATION["evidence"], "campaign_id": manifest["campaign_id"],
            "session": session, "qualification_sha256": identity(bundle),
            "policy_sha256": identity(bundle["policy"]), "preparation_policy_sha256": identity(PREPARATION),
            "provenance_sha256": identity(provenance), "manifest_sha256": identity(manifest),
            "configuration_sha256": provenance["configuration_sha256"],
            "schedule_sha256": provenance["schedule_sha256"], "samples": len(rows),
            "observations_sha256": identity(rows), "status": readiness(rows, manifest["host"]),
            "interruption": interruption}


def elapsed_ms(origin, timestamp):
    """Round the attempt-relative interval to nearest ms, ties to even."""
    return round(Fraction(timestamp - origin, NS))


def guard_status(rows, sample, attempt_ns, start, end, admission):
    for value in (attempt_ns, start, end, admission):
        integer(value, "launch clock")
    exact(sample["elapsed_ms"], elapsed_ms(attempt_ns, end), "launch observation time")
    reference = rows[-1]["observation"]
    counters = ThermalCounters(reference["thermal"], zones=True)
    thermal = sample["thermal"]
    counters.observe(thermal)
    observe_resources(sample["disks"], sample["memory"])
    require(sample["disks"].keys() == reference["disks"].keys(), "guard disk set changed")
    states = [control_status(sample["controls"], reading_controls(reference), discovery=True),
              temperature_window(rows, thermal), *resource_status(sample)]
    if counters.increased:
        states.append(FAIL)
    current = sensor(thermal)
    if counters.incomplete or current is None:
        states.append(UNCERTAIN)
    if current is not None and current != sensor(reference["thermal"]):
        states.append(FAIL)
    endpoint = rows[-1]["end_ns"]
    if not endpoint <= attempt_ns <= start <= end <= admission <= endpoint + PREPARATION["max_launch_ms"] * NS:
        states.append(UNCERTAIN)
    return combine(states)


def validate_launch(record, rows, seal, sample, outcome):
    if record is None:
        require(outcome["processes"] == {} and outcome["status"] not in ("valid", *DENIED.values()),
                "missing launch guard")
        return UNCERTAIN
    fields(record, "attempt_ns start_ns end_ns admission_ns status preparation_sha256", "launch guard")
    exact(record["preparation_sha256"], seal, "launch preparation binding")
    fields(sample, "elapsed_ms disks memory server_sampled_rss_bytes driver_sampled_rss_bytes "
           "thermal load_1_5_15_minutes controls cooldown_ms", "guard observation")
    exact(sample["cooldown_ms"], None, "premature guard cooldown")
    origin, admission = record["attempt_ns"], record["admission_ns"]
    status = guard_status(rows, sample, origin, record["start_ns"], record["end_ns"], admission)
    require(rows[-1]["end_ns"] <= origin <= record["start_ns"] <= record["end_ns"] <= admission
            and elapsed_ms(origin, admission) <= outcome["elapsed_ms"], "inconsistent launch chronology")
    exact(record["status"], status, "launch readiness")
    if status == PASS:
        require(outcome["status"] not in DENIED.values(), "contradictory guard rejection")
    else:
        require(outcome["processes"] == {} and outcome["status"] in
                (DENIED[status], "resource_invalid", "provenance_mismatch"), "launch after rejected guard")
    return status
