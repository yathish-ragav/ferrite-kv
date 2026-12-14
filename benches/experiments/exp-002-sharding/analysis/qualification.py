"""Descriptive pilot qualification. No process execution or implicit operator approval."""

from fractions import Fraction
from pathlib import Path
import re

from supervisor.configuration import canonical, exact, fields, identity, require
from supervisor.qualification import (DECISION_SCHEMA, POLICY, POLICY_V1, STORAGE, SYNTHETIC,
                                      digest, replay_evaluator, timestamp)
from supervisor.resources import UNAVAILABLE, controls, validate_thermal

from .statistics import describe

PASS, FAIL, UNCERTAIN = "PASS", "FAIL", "INCONCLUSIVE"


def combine(statuses):
    if FAIL in statuses:
        return FAIL
    return UNCERTAIN if UNCERTAIN in statuses else PASS


def check(condition):
    return PASS if condition else FAIL


def worker_capacity(runs):
    groups = {}
    for run in runs:
        if run["workload_id"] in ("P4", "P5"):
            groups.setdefault(run["group_id"], {})[run["driver_workers"]] = run
    observations, results = {}, []
    rule = POLICY["workers"]
    for case in ("p4", "p5"):
        effects = []
        for rep in range(1, rule["repetitions_per_case"] + 1):
            key = f"b01-{case}-r{rep}"
            group = groups.get(key, {})
            if set(group) != {4, 8} or group[4]["generation"] != group[8]["generation"]:
                return UNCERTAIN, observations
            four, eight = (group[w]["all_in_window"] for w in (4, 8))
            if four <= 0 or eight <= 0:
                return UNCERTAIN, observations
            observations[key] = {"eight": eight, "four": four}
            effects.append(100 * (eight - four) > rule["max_gain_percent"] * four)
        results.append(FAIL if all(effects) else UNCERTAIN if any(effects) else PASS)
    return combine(results), observations


def stability(bins, min_warmup):
    rule = POLICY["window"]
    if len(bins) != rule["bins"] or min_warmup is None:
        return UNCERTAIN
    if min_warmup < rule["warmup_min_per_client"] or min(bins) <= 0:
        return FAIL
    stats = describe(bins)
    median = stats["median"]
    first, last = sum(bins[:5]), sum(bins[5:])
    return check(stats["iqr"] * 100 <= median * rule["max_iqr_percent"] and
                 abs(last - first) * 100 <= first * rule["max_half_drift_percent"] and
                 max(abs(value - median) for value in bins) * 100 <= median * rule["max_bin_deviation_percent"])


def late_status(late, total, scope):
    if not total or late is None:
        return UNCERTAIN
    return check(0 <= late <= total and late * 1_000_000 <= total * POLICY["late"][scope + "_per_million"])


def projection(observations):
    if not observations:
        return None
    rule = POLICY["storage"]
    report = max(item["report_bytes"] for item in observations)
    logs = max(item["log_bytes"] for item in observations)
    samples = max(item["samples"] for item in observations) + rule["extra_samples"]
    sample_size = max(item["max_sample_bytes"] for item in observations)
    per_attempt = ((report * rule["report_percent"] + 99) // 100 + logs +
                   samples * sample_size + rule["per_attempt_metadata_bytes"])
    attempts = rule["primary_runs"] + rule["replacement_runs"]
    projected = rule["fixed_bytes"] + (attempts * per_attempt * rule["safety_percent"] + 99) // 100
    reserve = rule["attempt_bytes"] + rule["terminal_bytes"] + rule["session_open_bytes"]
    return {"report_bytes": report, "log_bytes": logs, "samples": samples,
            "max_sample_bytes": sample_size, "per_attempt_bytes": per_attempt,
            "projected_bytes": projected, "reserve_bytes": reserve, "required_bytes": projected + reserve}


def projection_status(estimate):
    if estimate is None:
        return UNCERTAIN
    return check(estimate["required_bytes"] <= STORAGE["budget_bytes"])


def counters(thermal):
    values = thermal.get("throttle_event_counts")
    if not isinstance(values, dict) or not values or not all(
            type(v) is str and re.fullmatch("[0-9]{1,20}", v) for v in values.values()):
        return None
    return {name: int(value) for name, value in values.items()}


class ThermalCounters:
    """V2 compares each path with its own baseline and last readable endpoint."""

    def __init__(self, thermal):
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
        validate_thermal(thermal, discovery=True)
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
    readings = [temperatures.get(str(Path(path).with_name("temp")))
                for path, name in zones.items() if name == "x86_pkg_temp" and Path(path).name]
    if len(readings) != 1 or not isinstance(readings[0], str) or not re.fullmatch("[0-9]{1,6}", readings[0]):
        return None
    return int(readings[0])


def control_status(current, reference):
    fields(current, "frequency_sha256 mains platform_profile", "pilot controls")
    states = []
    for key in current:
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


class Observations:
    """Reduce telemetry while the evidence reader holds the campaign lock."""

    def __init__(self, host, policy=POLICY):
        fields(host["frequency_policy"], "governor driver minimum_khz maximum_khz", "frequency policy")
        fields(host["power_supply"], "type online status", "power supply")
        self.reference = controls(host["frequency_policy"], host["power_supply"], host["platform_profile"])
        self.evaluator = replay_evaluator(policy)
        if self.evaluator == POLICY_V1["evaluator"]:
            fields(host["thermal"], "millidegree_celsius zone_type hwmon_millidegree_celsius "
                   "throttle_event_counts", "host thermal sensors")
            self.thermal = None
            self.initial = counters(host["thermal"])
            self.previous = self.initial
            self.maximum_delta = None
            incomplete = not self.initial
        else:
            self.thermal = ThermalCounters(host["thermal"])
            incomplete = self.thermal.incomplete
        self.baseline_temp = package_temperature(host["thermal"])
        self.states = {"controls": control_status(self.reference, self.reference),
                       "throttle": UNCERTAIN if incomplete else PASS, "load": background(host),
                       "memory": PASS, "disk": PASS, "cooldown": PASS, "coverage": PASS}
        self.last_time = None
        self.sealed_utc = None
        self.sessions = 0
        self.in_session = False
        self.incomplete = {name for name, status in self.states.items() if status == UNCERTAIN}
        self.control_counts = {FAIL: 0, UNCERTAIN: 0}
        self.runs = []
        self.minima = {}
        self.resources(host, True)

    def chronology(self, *times):
        for when in times:
            require(self.last_time is None or when >= self.last_time, "inconsistent pilot chronology")
            self.last_time = when

    def boundary(self, item):
        self.chronology(timestamp(item["utc"]))
        self.in_session = not self.in_session
        if self.in_session:
            self.sessions += 1
        else:
            self.sealed_utc = item["utc"]
        self.resources(item, self.in_session)

    def update(self, name, status):
        if status == UNCERTAIN:
            self.incomplete.add(name)
        self.states[name] = combine([self.states[name], status])

    def resources(self, sample, start=False):
        memory, disk = resource_status(sample, start)
        self.update("memory", memory)
        self.update("disk", disk)
        swap = sample["memory"]["swap_total_bytes"]
        if type(swap) is int:
            self.minima["max_swap_total_bytes"] = max(swap, self.minima.get("max_swap_total_bytes", 0))
        for name, value in (("available_memory", sample["memory"]["available_bytes"]),
                            ("start_memory", sample["memory"]["available_bytes"] if start else None),
                            ("output_free", sample["disks"]["output"]["available_bytes"]),
                            ("disk_free", min((d["available_bytes"] for d in sample["disks"].values()
                                               if type(d["available_bytes"]) is int), default=None))):
            if type(value) is int:
                self.minima[name] = min(value, self.minima.get(name, value))

    def legacy_throttle(self, sample):
        """Preserve v1 whole-map comparison for historical decisions."""
        values = counters(sample["thermal"])
        if not values or not self.previous or values.keys() != self.previous.keys():
            self.update("throttle", UNCERTAIN)
        else:
            for name, value in values.items():
                if value < self.previous[name]:
                    self.update("throttle", UNCERTAIN)
                delta = value - self.initial[name]
                self.maximum_delta = max(delta, self.maximum_delta or 0)
                if value - self.previous[name] > POLICY_V1["environment"]["throttle_delta"]:
                    self.update("throttle", FAIL)
            self.previous = values

    def attempt(self, attempt, samples, sizes, valid, duration=None):
        elapsed, largest, count, gap = 0, 0, 0, 0
        final = None
        for sample in samples:
            self.resources(sample)
            count += 1
            largest = max(largest, len(canonical(sample)))
            gap = max(gap, sample["elapsed_ms"] - elapsed)
            elapsed = sample["elapsed_ms"]
            control = control_status(sample["controls"], self.reference)
            if control != PASS:
                self.control_counts[control] += 1
            self.update("controls", control)
            if self.thermal is None:
                self.legacy_throttle(sample)
            else:
                self.thermal.observe(sample["thermal"])
            require(final is None or final["cooldown_ms"] is None, "premature cooldown endpoint")
            final = sample
        if self.thermal is not None:
            if not count:
                self.thermal.missing_attempt()
            if self.thermal.incomplete:
                self.update("throttle", UNCERTAIN)
            if self.thermal.increased:
                self.update("throttle", FAIL)
        rule = POLICY["environment"]
        cooldown = final["cooldown_ms"] if final else None
        temp = package_temperature(final["thermal"]) if final else None
        rise = None if temp is None or self.baseline_temp is None else temp - self.baseline_temp
        if valid:
            if cooldown is None or rise is None:
                self.update("cooldown", UNCERTAIN)
            else:
                self.update("cooldown", check(cooldown >= rule["cooldown_ms"] and
                                              rise <= rule["max_recovery_rise_mc"]))
            if duration is not None:
                gap = max(gap, duration - elapsed)
            observed_work = elapsed - (cooldown or 0)
            if (gap > rule["max_sample_gap_ms"] or elapsed < rule["minimum_attempt_ms"] or count < 2
                    or observed_work < rule["minimum_attempt_ms"] - rule["cooldown_ms"]):
                self.update("coverage", UNCERTAIN)
        self.runs.append(attempt | {"samples": count, "max_sample_bytes": largest, "gap_ms": gap,
                                    "elapsed_ms": elapsed, "cooldown_ms": cooldown, "rise_mc": rise,
                                    "report_bytes": sizes["driver.stdout"],
                                    "log_bytes": sum(sizes[k] for k in ("server.stdout", "server.stderr",
                                                                       "driver.stderr"))})


def evaluate(snapshot):
    manifest = snapshot.manifest
    require(snapshot.config["campaign_mode"] == "pilot" and "qualification" in manifest and
            snapshot.validation["sessions"] > 0, "qualification requires a sealed, bound pilot")
    bound = manifest["qualification"]
    telemetry = snapshot.observations
    evaluator = replay_evaluator(bound["policy"])
    exact(telemetry.evaluator, evaluator, "bound observation evaluator")
    exact(bound["approval"]["policy_sha256"], identity(bound["policy"]), "approved policy")
    active = snapshot.active
    hashes = snapshot.validation["hashes"]
    seals = hashes["seals"]
    final_seal = f"s{telemetry.sessions:04d}.json"
    inputs = {"campaign_id": manifest["campaign_id"], "active_attempts": active,
              "hashes": hashes | {"seals": {"all_sha256": identity(seals), "final": seals[final_seal]}},
              "sealed_utc": telemetry.sealed_utc, "build_sha256": identity(bound["build"]),
              "authorization_sha256": identity(bound["approval"]), "policy_sha256": identity(bound["policy"]),
              "source_revision": bound["build"]["source"]["revision"],
              "configuration_sha256": manifest["provenance"]["configuration_sha256"],
              "schedule_sha256": manifest["provenance"]["schedule_sha256"]}
    evidence = identity(inputs)
    criteria = []

    def add(name, condition, observed, status, reason):
        missing = observed is None or name in telemetry.incomplete
        criteria.append({"criterion": name, "required": condition, "observed": observed,
                         "availability": "incomplete" if missing else "recorded",
                         "status": status, "evidence_sha256": evidence, "reason": reason})

    excluded = snapshot.exclusions["attempts"]
    complete = snapshot.validation["complete"] and len(snapshot.runs) == len(active) == 14
    failures = sorted({entry["status"] for entry in excluded if entry["status"] != "valid"})
    terminal = snapshot.validation["terminal_status"]
    hard = set(failures + [terminal]) - {"valid", "interrupted", "resource_invalid", "storage_suspended"}
    clean = complete and not excluded and telemetry.sessions == 1
    correctness = FAIL if hard else PASS if clean else UNCERTAIN
    add("correctness", POLICY["correctness"], {"active_count": len(active), "failures": failures,
        "sessions": telemetry.sessions, "excluded_count": len(excluded), "terminal": terminal}, correctness,
        "Sealed replay checks driver admission, sweeps, cleanup and generations. Resumption or exclusion "
        "requires review. Correctness, execution or identity failures block qualification.")
    if complete:
        status, workers = worker_capacity(snapshot.runs)
        add("workers", POLICY["workers"], workers, status, {
            PASS: "All four gains within tolerance. Retain four workers.",
            FAIL: "Repeated material gain for a case. Review a new eight-worker plan.",
            UNCERTAIN: "Missing or contradictory matched diagnostics."}[status])
        windows, late = {}, {}
        late_count = completed = 0
        for run in snapshot.runs:
            key = run["logical_run_id"]
            bins = [s["all_completions_per_second"] for s in snapshot.seconds
                    if s["logical_run_id"] == key and s["window"] == "measurement"]
            minimum = min(c["get_warmup_completed"] + c["set_warmup_completed"]
                          for c in snapshot.clients if c["logical_run_id"] == key)
            windows[key] = {"bins": bins, "min_warmup": minimum, "status": stability(bins, minimum)}
            count, total = run["all_late"], run["all_completed"]
            late_count += count
            completed += total
            late[key] = {"late": count, "completed": total, "status": late_status(count, total, "run")}
        late["campaign"] = {"late": late_count, "completed": completed,
                            "status": late_status(late_count, completed, "campaign")}
        add("window", POLICY["window"], windows, combine([item["status"] for item in windows.values()]),
            "Screen all complete measured bins for dispersion, excursions and drift. Revisit durations on failure.")
        add("late", POLICY["late"], late, combine([item["status"] for item in late.values()]),
            "Check each run and the pooled completion fraction including validated drain responses.")
    else:
        for key in ("workers", "window", "late"):
            add(key, POLICY[key], None, UNCERTAIN, "Complete active pilot required for performance diagnostics.")

    if not active:
        for name in ("coverage", "cooldown", "throttle"):
            telemetry.update(name, UNCERTAIN)
    recovered = [r for r in telemetry.runs if r["rise_mc"] is not None]
    durations = [r["cooldown_ms"] for r in telemetry.runs if r["cooldown_ms"] is not None]
    observations = {
        "memory": telemetry.minima, "disk": telemetry.minima,
        "controls": {"baseline": telemetry.reference, "exceptions": telemetry.control_counts},
        "throttle": ({"max_delta": telemetry.maximum_delta} if telemetry.thermal is None
                     else telemetry.thermal.diagnostics.copy()),
        "load": {"averages": manifest["host"]["load_1_5_15_minutes"],
                 "affinity": manifest["host"]["affinity_cpu_ids"]},
        "cooldown": {"endpoints": len(recovered), "baseline_mc": telemetry.baseline_temp,
                     "max_rise_mc": max((r["rise_mc"] for r in recovered), default=None),
                     "min_cooldown_ms": min(durations, default=None)},
        "coverage": {"max_gap_ms": max((r["gap_ms"] for r in telemetry.runs), default=None),
                     "min_span_ms": min((r["elapsed_ms"] for r in telemetry.runs), default=None)}}
    reasons = {"memory": "Available memory at start and all recorded boundaries, with zero swap.",
               "disk": "Mandatory disk floor across monitored filesystems.",
               "controls": "Match AC, platform profile and frequency policy throughout sampling.",
               "throttle": "Counter increases fail. Resets or missing counter sets need review.",
               "load": "Initial one-minute load relative to the available logical CPUs.",
               "cooldown": "Compare package temperature after each cooldown to the initial host reading.",
               "coverage": "Require a complete observation interval and bounded gaps."}
    if telemetry.thermal is not None:
        reasons["throttle"] = ("Any same-path increase fails. Require complete discovery, "
                               "unchanged paths and readable counters without resets or gaps.")
    for name, status in telemetry.states.items():
        rule = {"memory": POLICY["memory"], "disk": POLICY["storage"]}.get(name, POLICY["environment"])
        add(name, rule, observations[name], status, reasons[name])
    estimate = projection(telemetry.runs) if complete else None
    status = projection_status(estimate)
    add("projection", POLICY["storage"], estimate, status, "Projected primary retention plus publication reserve.")
    overall = combine([criterion["status"] for criterion in criteria])
    synthetic = bound["build"]["kind"] == SYNTHETIC
    return {"schema": DECISION_SCHEMA[evaluator], "evaluator": evaluator,
            "evidence_class": SYNTHETIC if synthetic else "pilot", "inputs": inputs,
            "evidence_sha256": evidence, "criteria": criteria, "projection": estimate,
            "primary_configuration_sha256": POLICY["primary_configuration_sha256"],
            "primary_schedule_sha256": POLICY["primary_schedule_sha256"],
            "status": overall, "eligible_for_primary_approval": overall == PASS and not synthetic}
