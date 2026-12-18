"""Qualification controls using only explicitly synthetic stream and host data."""

from copy import deepcopy
import hashlib
import io
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from _synthetic import DISKS, MEMORY, STAMP, SAMPLES, attempt, complete, fingerprints, inputs
from _support import EXPERIMENT, progress
import analyze
from analysis.evidence import load
from analysis.qualification import (Observations, background, control_status, evaluate, late_status,
                                    projection, projection_status, resource_status, stability, worker_capacity)
from supervisor import resources
from supervisor.artifacts import Campaign, FROZEN, checksums, document
from supervisor.campaign import match_current, release_build, resume
from supervisor.cli import main
from supervisor.configuration import GIB, Invalid, canonical, identity
from supervisor.qualification import (POLICY, POLICY_V1, POLICY_V2, SYNTHETIC, authorization, binding, build_record,
                                      validate_build)
from supervisor.resources import controls


def recorded_inputs(parent):
    config, schedule, provenance, boundary = inputs("pilot")
    provenance["source"]["staged_diff_identity_sha256"] = hashlib.sha256(b"").hexdigest()
    provenance["build"].update(target_directory="/synthetic", rustc="rustc synthetic\nhost: x86_64-test",
                               cargo="cargo synthetic")
    provenance["build"]["environment_sha256"]["CARGO_TARGET_DIR"] = hashlib.sha256(b"/synthetic").hexdigest()
    for role, location in (("server", "ferrite-kv"), ("driver", "examples/exp002")):
        provenance["executables"][role]["path"] = "/synthetic/release/" + location
    boundary.update(source_sha256=identity(provenance["source"]),
                    executables_sha256=identity(provenance["executables"]))
    build = build_record(provenance, "b" * 64, STAMP, STAMP, SYNTHETIC)
    destination = parent / (schedule["plan_id"] + "-" + "1" * 32)
    approval = authorization(build, "pilot", destination, "synthetic-test", STAMP)
    return config, schedule, provenance, boundary, build, approval


def v2_thermal(reading):
    """Represent the current collector's readings in the frozen v2 grammar."""
    return {k: v for k, v in reading.items() if k != "zone_discovery"}


def environment(policy=POLICY):
    frequency = {name: {"policy0": setting} for name, setting in
                 (("governor", "powersave"), ("driver", "test"), ("minimum_khz", "100"),
                  ("maximum_khz", "1000"))}
    supply = {"type": {"/test/type": "Mains"}, "online": {"/test/online": "1"}, "status": "unavailable"}
    thermal = {"zone_type": {"/cpu/type": "x86_pkg_temp"}, "millidegree_celsius": {"/cpu/temp": "50000"},
               "hwmon_millidegree_celsius": "unavailable", "throttle_event_counts": {"cpu": "7"}}
    if policy is not POLICY_V1:
        thermal["throttle_discovery"] = "complete"
    if policy is POLICY:
        thermal["zone_discovery"] = "complete"
        frequency = {key: {f"/policy0/{attr}": frequency[key]["policy0"]}
                     for key, attr in resources.FREQUENCY.items()}
        frequency["discovery"] = "complete"
        supply.update(discovery="complete", status={"/test/status": "unavailable"})
    host = dict.fromkeys(("os", "kernel", "architecture", "os_release", "cpu_model", "physical_topology",
                          "byte_order", "limits", "cgroups"), SYNTHETIC)
    host.update(frequency_policy=frequency, power_supply=supply, thermal=thermal,
                load_1_5_15_minutes=["1.000", "1.000", "1.000"], platform_profile="balanced",
                memory=MEMORY, disks=DISKS, logical_cpus=4, affinity_cpu_ids=[0, 1, 2, 3],
                server_workers_requested=16, driver_workers_scheduled=[4, 8])
    reduce_controls = controls if policy is POLICY else resources.legacy_controls
    sample = SAMPLES[0] | {"thermal": thermal, "controls": reduce_controls(frequency, supply, "balanced"),
                           "cooldown_ms": None}
    samples = [deepcopy(sample | {"elapsed_ms": i * 1000}) for i in range(21)]
    samples[-1]["cooldown_ms"] = 5000
    return host, samples


def stable_report(report):
    for client in report["clients"]:
        get, sets = client["cohort"]["successful"]
        client["warmup"] = progress(get, sets, 163840)
        client["completion"]["per_second"] = [[get // 10, sets // 10]] * 10 + [[0, 0]] * 5
    report["warmup"] = report["cohort"]
    get, sets = report["cohort"]
    report["measurement"]["per_second"] = [[get // 10, sets // 10]] * 10 + [[0, 0]] * 5


def synthetic_pilot(root, change=None, limit=14, policy=POLICY_V2, observations=None):
    config, schedule, provenance, boundary, build, approval = recorded_inputs(root)
    host, samples = observations or environment(policy)
    if change:
        change(samples)
    if policy is not POLICY:
        # Reconstruct a historical fixture without an obsolete issuance path.
        bundle = {"build": build, "policy": policy, "approval": approval | {"policy_sha256": identity(policy)}}
    else:
        bundle = binding(build, policy, approval)
    if policy is POLICY:
        from _preparation import prepare, split_host
        host, reading = split_host(host)
    campaign = Campaign.initialize(root, config, schedule, provenance, host, qualification=bundle)
    campaign.session_start(1, boundary)
    launch = prepare(campaign, 1, reading) if policy is POLICY else None
    for row in schedule["runs"][:limit]:
        attempt(campaign, config, row, counts=100, change_report=stable_report, samples=samples,
                elapsed_ms=20001, launch=launch)
        launch = None
    campaign.session_end(1, "valid" if limit == 14 else "interrupted", None, boundary)
    return campaign


class ThresholdTests(unittest.TestCase):
    def test_worker_both_repetitions_and_both_cases(self):
        runs = [row | {"generation": 1, "all_in_window": 105 if row["driver_workers"] == 8 else 100}
                for row in inputs("pilot")[1]["runs"]]
        self.assertEqual(worker_capacity(runs)[0], "PASS")
        runs[8]["all_in_window"] = 106
        self.assertEqual(worker_capacity(runs)[0], "INCONCLUSIVE")
        runs[10]["all_in_window"] = 106
        self.assertEqual(worker_capacity(runs)[0], "FAIL")
        self.assertEqual(worker_capacity(runs[:-1])[0], "INCONCLUSIVE")

    def test_window_drift_and_warmup(self):
        self.assertEqual(stability([100] * 10, 1), "PASS")
        self.assertEqual(stability([100] * 10, 0), "FAIL")
        self.assertEqual(stability([100] * 9, 1), "INCONCLUSIVE")
        self.assertEqual(stability([100] * 5 + [110] * 5, 1), "PASS")
        self.assertEqual(stability([100] * 5 + [110] * 4 + [111], 1), "FAIL")

    def test_dispersion_and_bin_excursions(self):
        self.assertEqual(stability([95, 105] * 5, 1), "PASS")
        self.assertEqual(stability([94, 105] * 5, 1), "FAIL")
        self.assertEqual(stability([125] + [100] * 9, 1), "PASS")
        self.assertEqual(stability([126] + [100] * 9, 1), "FAIL")
        self.assertEqual(stability([100] * 9 + [0], 1), "FAIL")

    def test_drain_denominators(self):
        for scope, allowed in (("run", 1000), ("campaign", 500)):
            self.assertEqual(late_status(allowed, 1_000_000, scope), "PASS")
            self.assertEqual(late_status(allowed + 1, 1_000_000, scope), "FAIL")
            self.assertEqual(late_status(0, 0, scope), "INCONCLUSIVE")

    def test_memory_swap_and_disk_edges(self):
        for start, threshold in ((True, 4 * GIB), (False, 2 * GIB)):
            for delta, expected in ((0, "PASS"), (-1, "FAIL")):
                sample = {"memory": MEMORY | {"available_bytes": threshold + delta},
                          "disks": {"output": {"available_bytes": 3 * GIB + delta}}}
                self.assertEqual(resource_status(sample, start), (expected, expected))
        sample["memory"] = MEMORY | {"swap_total_bytes": 1}
        self.assertEqual(resource_status(sample)[0], "FAIL")
        sample["memory"] = MEMORY | {"available_bytes": "unavailable"}
        self.assertEqual(resource_status(sample)[0], "INCONCLUSIVE")

    def test_counters_and_cooldown_boundaries(self):
        for reading, milliseconds, temperature, expected in (
                ("7", 5000, "55000", ("PASS", "PASS")),
                ("8", 5000, "55000", ("FAIL", "PASS")),
                ("6", 5000, "55000", ("INCONCLUSIVE", "PASS")),
                ("7", 4999, "55000", ("PASS", "FAIL")),
                ("7", 5000, "55001", ("PASS", "FAIL")),
                ("7", None, "55000", ("PASS", "INCONCLUSIVE"))):
            host, samples = environment(POLICY_V2)
            samples[-1]["cooldown_ms"] = milliseconds
            samples[-1]["thermal"]["millidegree_celsius"]["/cpu/temp"] = temperature
            samples[-1]["thermal"]["throttle_event_counts"]["cpu"] = reading
            observations = Observations(host)
            observations.attempt({}, samples, dict.fromkeys(
                ("driver.stdout", "server.stdout", "driver.stderr", "server.stderr"), 1), True)
            self.assertEqual((observations.states["throttle"], observations.states["cooldown"]), expected)

    def test_load_frequency_ac_and_missing_platform(self):
        host, samples = environment(POLICY_V2)
        self.assertEqual(background(host), "PASS")
        host["load_1_5_15_minutes"][0] = "1.001"
        self.assertEqual(background(host), "FAIL")
        reference = samples[0]["controls"]
        for key, value, result in (("mains", "offline", "FAIL"), ("platform_profile", "quiet", "FAIL"),
                                   ("platform_profile", "unavailable", "INCONCLUSIVE"),
                                   ("frequency_sha256", "0" * 64, "FAIL")):
            self.assertEqual(control_status(reference | {key: value}, reference), result)

    def test_observation_gap_and_span(self):
        for delta, expected in ((0, "PASS"), (1, "INCONCLUSIVE")):
            host, samples = environment(POLICY_V2)
            samples[1]["elapsed_ms"] = 2500 + delta
            del samples[2]
            sizes = dict.fromkeys(("driver.stdout", "server.stdout", "driver.stderr", "server.stderr"), 1)
            observed = Observations(host)
            observed.attempt({}, samples, sizes, True)
            self.assertEqual(observed.states["coverage"], expected)
            observed = Observations(host)
            samples[1]["elapsed_ms"] = 2500
            samples[-1]["elapsed_ms"] -= delta
            observed.attempt({}, samples, sizes, True)
            self.assertEqual(observed.states["coverage"], expected)

    def test_projection_budget_boundary(self):
        self.assertEqual(projection_status(None), "INCONCLUSIVE")
        self.assertEqual(projection_status({"required_bytes": 262144000}), "PASS")
        self.assertEqual(projection_status({"required_bytes": 262144001}), "FAIL")

    def test_projection_includes_replacement_metadata_and_full_reserve(self):
        sizes = [{"report_bytes": 100, "log_bytes": 20, "samples": 25, "max_sample_bytes": 5000}]
        expected = 5 * 1024**2 + 304 * (200 + 20 + 37 * 5000 + 32768) * 125 // 100
        self.assertEqual(projection(sizes)["required_bytes"], expected + 20512768 + 3 * 65536)
        sizes[0]["report_bytes"] = 3 * 1024**2
        self.assertGreater(projection(sizes)["required_bytes"], 250 * 1024**2)


class ThermalTests(unittest.TestCase):
    def reduce_counts(self, baseline, readings, policy=POLICY_V2):
        host, samples = environment(policy)
        host["thermal"]["throttle_event_counts"] = baseline
        self.assertLessEqual(len(readings), len(samples))
        for sample, counts in zip(samples, readings):
            sample["thermal"]["throttle_event_counts"] = counts
        observations = Observations(host, policy)
        sizes = dict.fromkeys(("driver.stdout", "server.stdout", "driver.stderr", "server.stderr"), 1)
        observations.attempt({}, samples[:len(readings)], sizes, True)
        return observations

    def test_whole_map_v1_regressions(self):
        for readings, status, delta in (
                ([{"a": "8", "b": "7"}], "FAIL", 1),
                ([{"a": "6", "b": "7"}], "INCONCLUSIVE", 0),
                ([{"a": "8"}], "INCONCLUSIVE", None),
                ([{"a": "8", "b": "unavailable"}], "INCONCLUSIVE", None),
                ([{"a": "2", "b": "7"}, {"a": "4", "b": "7"}], "FAIL", 0)):
            with self.subTest(readings=readings):
                obs = self.reduce_counts({"a": "7", "b": "7"}, readings, POLICY_V1)
                self.assertEqual((obs.states["throttle"], obs.maximum_delta), (status, delta))

    def test_independent_paths_and_incomplete_evidence(self):
        for other, issue in (({}, "missing_paths"), ({"b": "unavailable"}, "unreadable_paths"),
                             ({"b": "-1"}, "unreadable_paths"), ({"b": "6"}, "resets"),
                             ({"b": "7", "extra": "9"}, "unexpected_paths")):
            for value, status in (("0", "INCONCLUSIVE"), ("1", "FAIL")):
                with self.subTest(other=other, value=value):
                    obs = self.reduce_counts({"a": "0", "b": "7"}, [{"a": value} | other])
                    self.assertEqual(obs.states["throttle"], status)
                    self.assertIn("throttle", obs.incomplete)
                    self.assertEqual(obs.thermal.diagnostics[issue], 1)
                    self.assertEqual(obs.thermal.diagnostics["max_adjacent_increase"], int(value))

    def test_package_copies_use_maxima(self):
        def copies(value):
            return {f"cpu{i}/package_throttle_count": value for i in range(4)}

        for readings, status, baseline, adjacent in (
                (["0", "0"], "PASS", 0, 0), (["2", "5"], "FAIL", 5, 3)):
            with self.subTest(readings=readings):
                obs = self.reduce_counts(copies("0"), list(map(copies, readings)))
                self.assertEqual(obs.states["throttle"], status)
                self.assertNotIn("throttle", obs.incomplete)
                self.assertEqual(obs.thermal.diagnostics["max_baseline_delta"], baseline)
                self.assertEqual(obs.thermal.diagnostics["max_adjacent_increase"], adjacent)

    def test_reset_then_increase_below_baseline_survives_loss(self):
        obs = self.reduce_counts({"a": "7"}, [{"a": "2"}, {"a": "4"}, "unavailable"])
        self.assertEqual(obs.states["throttle"], "FAIL")
        self.assertIn("throttle", obs.incomplete)
        self.assertEqual(obs.thermal.diagnostics, {
            "max_baseline_delta": 0, "max_adjacent_increase": 2, "max_gap_increase": None,
            "resets": 1, "missing_paths": 1, "unreadable_paths": 0, "unexpected_paths": 0,
            "unavailable_maps": 1, "truncated_maps": 0, "unknown_maps": 0})

    def test_unobserved_interval_is_never_adjacent_or_stable(self):
        for gap in ({}, {"a": "?"}, {"replacement": "99"}, "unavailable"):
            for endpoint, status, increase, resets in (
                    ("6", "INCONCLUSIVE", 0, 1), ("7", "INCONCLUSIVE", 0, 0), ("8", "FAIL", 1, 0)):
                with self.subTest(gap=gap, endpoint=endpoint):
                    obs = self.reduce_counts({"a": "7"}, [gap, {"a": endpoint}])
                    self.assertEqual(obs.states["throttle"], status)
                    self.assertIn("throttle", obs.incomplete)
                    diag = obs.thermal.diagnostics
                    self.assertIsNone(diag["max_adjacent_increase"])
                    self.assertEqual(diag["max_gap_increase"], increase)
                    self.assertEqual(diag["resets"], resets)

    def test_complete_discovery_requires_at_least_one_counter(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(resources, "SYS", Path(tmp)):
            base = Path(tmp) / "devices/system/cpu"
            base.mkdir(parents=True)
            for count, status in ((0, "INCONCLUSIVE"), (1, "PASS"), (64, "PASS")):
                with self.subTest(count=count):
                    for index in range(count):
                        path = base / f"cpu{index}/thermal_throttle/core_throttle_count"
                        path.parent.mkdir(parents=True, exist_ok=True)
                        path.write_text("0")
                    host, samples = environment(POLICY_V2)
                    host["thermal"] = v2_thermal(resources.thermal())
                    self.assertEqual(host["thermal"]["throttle_discovery"], "complete")
                    samples[0]["thermal"] = v2_thermal(resources.thermal())
                    sizes = dict.fromkeys(("driver.stdout", "server.stdout", "driver.stderr", "server.stderr"), 1)
                    obs = Observations(host)
                    obs.attempt({}, samples[:1], sizes, True)
                    self.assertEqual(obs.states["throttle"], status)

    def test_transient_overflow_and_unknown_discovery_are_sticky(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(resources, "SYS", Path(tmp)):
            base = Path(tmp) / "devices/system/cpu/cpu0/thermal_throttle"
            base.mkdir(parents=True)
            for i in range(64):
                (base / f"core{i}_throttle_count").write_text("7")
            stable = v2_thermal(resources.thermal())
            overflow = base / "package_throttle_count"
            overflow.write_text("7")
            truncated = v2_thermal(resources.thermal())
            overflow.unlink()
            # A second CPU whose throttle directory cannot be enumerated.
            (base.parents[1] / "cpu1").mkdir()
            unknown = v2_thermal(resources.thermal())
            (base / "core0_throttle_count").write_text("8")
            increase = v2_thermal(resources.thermal())
        self.assertEqual(stable["throttle_discovery"], "complete")
        self.assertEqual(unknown["throttle_discovery"], "unknown")
        sizes = dict.fromkeys(("driver.stdout", "server.stdout", "driver.stderr", "server.stderr"), 1)
        for first, readings, status in (
                (stable, [stable], "PASS"), (stable, [truncated, stable], "INCONCLUSIVE"),
                (truncated, [stable], "INCONCLUSIVE"), (unknown, [stable], "INCONCLUSIVE"),
                (stable, [unknown, stable], "INCONCLUSIVE"), (stable, [increase, truncated], "FAIL")):
            with self.subTest(first=first["throttle_discovery"], next=readings[0]["throttle_discovery"],
                              status=status):
                host, samples = environment(POLICY_V2)
                host["thermal"] = first
                for sample, thermal in zip(samples, readings):
                    sample["thermal"] = thermal
                obs = Observations(host)
                obs.attempt({}, samples[:len(readings)], sizes, True)
                self.assertEqual(obs.states["throttle"], status)
                self.assertEqual("throttle" in obs.incomplete, status != "PASS")

    def test_empty_attempt_breaks_adjacency_without_losing_last_reading(self):
        obs = self.reduce_counts({"cpu": "6"}, [])
        self.assertEqual(obs.states["throttle"], "INCONCLUSIVE")
        _, samples = environment(POLICY_V2)
        sizes = dict.fromkeys(("driver.stdout", "server.stdout", "driver.stderr", "server.stderr"), 1)
        obs.attempt({}, samples[:1], sizes, True)
        self.assertEqual(obs.states["throttle"], "FAIL")
        self.assertIsNone(obs.thermal.diagnostics["max_adjacent_increase"])
        self.assertEqual(obs.thermal.diagnostics["max_gap_increase"], 1)

    def test_first_readable_value_is_no_substitute_for_baseline(self):
        for baseline in ("unavailable", {}, {"a": "unavailable"}):
            for readings, status, adjacent in (([], "INCONCLUSIVE", None),
                                               ([{"a": "7"}], "INCONCLUSIVE", None),
                                               ([{"a": "7"}, {"a": "8"}], "FAIL", 1)):
                with self.subTest(baseline=baseline, readings=readings):
                    obs = self.reduce_counts(baseline, readings)
                    self.assertEqual(obs.states["throttle"], status)
                    self.assertIsNone(obs.thermal.diagnostics["max_baseline_delta"])
                    self.assertEqual(obs.thermal.diagnostics["max_adjacent_increase"], adjacent)


class RecordTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.build, self.approval = recorded_inputs(self.root)[-2:]

    def test_frozen_versions_and_prospective_binding(self):
        self.assertEqual(identity(POLICY_V1), "df00d70662a9e17d7b333f3413224bca378888277ecf0cf3a98600eaa4fbce9b")
        self.assertEqual(identity(POLICY_V2), "7af7ab77de99eca25598354deb12da9ba0af7920d9d4cca4e7f66bac1636ef07")
        old = self.approval | {"policy_sha256": identity(POLICY_V1)}
        for policy, approval in ((POLICY_V1, old), (POLICY_V1, self.approval), (POLICY, old)):
            with self.subTest(policy=policy["schema"]), self.assertRaises(Invalid):
                binding(self.build, policy, approval)

    def test_canonical_bounded_duplicate_rejection(self):
        record = self.root / "record.json"
        for raw in (b'{"schema":1,"schema":2}\n', b'{"x": 1}\n', b"x" * 65537):
            record.write_bytes(raw)
            with self.assertRaises(Invalid):
                document(record)

    def test_build_identity_and_nested_exact_fields(self):
        for name, replacement in (("schema", "v0"), ("extra", False), ("exit_codes", [False, 0]),
                                  ("experiment_sha256", "G" * 64), ("target", "different"),
                                  ("source", self.build["source"] | {"clean": False}),
                                  ("build", self.build["build"] | {"other": 1})):
            with self.subTest(name=name), self.assertRaises(Invalid):
                validate_build(self.build | {name: replacement})

    def test_synthetic_operator_wrong_mode_destination_and_budget(self):
        for key, value in (("mode", "primary"), ("approval", "operator-approved"), ("extra", True),
                           ("destination", "../path"), ("source_revision", "c" * 40),
                           ("configuration_sha256", "0" * 64), ("schedule_sha256", "0" * 64),
                           ("policy_sha256", "1" * 64), ("storage_policy", {"budget_bytes": 1})):
            with self.subTest(key=key), self.assertRaises(Invalid):
                binding(self.build, POLICY, self.approval | {key: value})

    def test_changed_build_image_source_and_policy(self):
        for change in ("image", "source", "policy", "experiment"):
            build, policy = deepcopy(self.build), deepcopy(POLICY)
            if change == "image":
                build["executables"]["driver"]["sha256"] = "c" * 64
            elif change == "source":
                build["source"].update(revision="c" * 40, upstream_revision="c" * 40)
            elif change == "policy":
                policy["workers"]["max_gain_percent"] += 1
            else:
                build["experiment_sha256"] = "e" * 64
            with self.subTest(change=change), self.assertRaises(Invalid):
                binding(build, policy, self.approval)

    def test_current_source_binary_environment_and_tree_are_all_bound(self):
        provenance = recorded_inputs(self.root)[2]
        match_current(self.build, provenance, "b" * 64)
        for section, field in (("source", "revision"), ("executables", "server"),
                               ("build", "environment_sha256")):
            changed = deepcopy(provenance)
            changed[section][field] = None
            with self.subTest(field=field), self.assertRaises(Invalid):
                match_current(self.build, changed, "b" * 64)
        with self.assertRaises(Invalid):
            match_current(self.build, provenance, "c" * 64)

    def test_reused_build_directory_rejected_without_build(self):
        with patch.dict(os.environ, CARGO_TARGET_DIR=str(self.root)), patch("subprocess.run") as build:
            with self.assertRaises(Invalid):
                release_build()
            build.assert_not_called()

    def test_approval_cannot_predate_build_or_use_noncanonical_time(self):
        for stamp in ("2026-12-12T23:59:59.999+00:00", "2026-12-13", STAMP.replace("T", " ")):
            with self.subTest(stamp=stamp), self.assertRaises(Invalid):
                binding(self.build, POLICY, self.approval | {"approved_utc": stamp})

    def test_missing_wrong_and_synthetic_pilot_approval_fail_before_work(self):
        for name, record in (("build", self.build), ("approval", self.approval), ("policy", POLICY)):
            (self.root / name).write_bytes(canonical(record))
        command = ["pilot", "--config", str(EXPERIMENT / "config/pilot.json"), "--server", "/no/server",
                   "--driver", "/no/driver", "--build-evidence", str(self.root / "build"),
                   "--policy", str(self.root / "policy"), "--output-root", str(self.root)]
        with patch("supervisor.campaign.execute") as launch, patch("subprocess.Popen") as spawn, patch("sys.stderr"):
            for mode in ("primary", "pilot"):
                self.assertEqual(main(command + ["--authorize-timed", mode]), 2)
                self.assertEqual(main(command + ["--authorize-timed", mode,
                                                 "--authorization", str(self.root / "approval")]), 2)
            spawn.assert_not_called()
            launch.assert_not_called()
        self.assertFalse(Path(self.approval["destination"]).exists())


class DecisionTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        stream = patch("supervisor.validation.workload_fingerprints", side_effect=fingerprints)
        stream.start()
        self.addCleanup(stream.stop)

    def test_sealed_65_path_overflow_never_qualifies(self):
        paths = set()
        for index in range(65):
            path = self.root / f"devices/system/cpu/cpu{index}/thermal_throttle/core_throttle_count"
            path.parent.mkdir(parents=True)
            path.write_text("7")
            paths.add(str(path))

        zone = self.root / "class/thermal/thermal_zone0"
        zone.mkdir(parents=True)
        (zone / "type").write_text("x86_pkg_temp")
        (zone / "temp").write_text("50000")
        host, samples = environment(POLICY_V2)
        with patch.object(resources, "SYS", self.root), patch.object(resources, "PROC", self.root):
            baseline = v2_thermal(resources.host({}, 16, [4, 8], pilot=True)["thermal"])
            host["thermal"] = baseline
            retained = baseline["throttle_event_counts"]
            omitted, = paths - retained.keys()
            Path(omitted).write_text("8")
            later = v2_thermal(resources.sample({}, pilot=True)["thermal"])
            self.assertEqual(retained, later["throttle_event_counts"])
            self.assertEqual(baseline["throttle_discovery"], "truncated")
            self.assertEqual(later["throttle_discovery"], "truncated")
            Path(min(retained)).write_text("8")
            increase = v2_thermal(resources.sample({}, pilot=True)["thermal"])

        for status in ("INCONCLUSIVE", "FAIL"):
            with self.subTest(status=status):
                for sample in samples:
                    sample["thermal"] = increase if status == "FAIL" else later
                parent = self.root / status
                parent.mkdir()
                snapshot = load(synthetic_pilot(parent, observations=(host, samples)).path)
                self.assertEqual(snapshot.pilot[0]["throttle_discovery_counts"], {"truncated": 21})
                result = evaluate(snapshot)
                self.assertEqual(result["status"], status)
                self.assertFalse(result["eligible_for_primary_approval"])
                for criterion in result["criteria"]:
                    if criterion["criterion"] == "throttle":
                        self.assertEqual(criterion["status"], status)
                        self.assertEqual(criterion["availability"], "incomplete")
                        self.assertEqual(criterion["observed"]["truncated_maps"], 1 + 14 * 21)
                    else:
                        self.assertEqual(criterion["status"], "PASS", criterion["criterion"])

    def test_discovery_is_required_and_version_bound(self):
        cases = [(policy, value) for policy in (POLICY_V2, POLICY)
                 for value in ("missing", None, True, "partial", "truncated")]
        for index, (policy, value) in enumerate(cases + [(POLICY_V1, "complete")]):
            for location in ("baseline", "sample"):
                with self.subTest(value=value, location=location):
                    parent = self.root / f"{index}-{location}"
                    parent.mkdir()
                    host, samples = environment(policy)
                    thermal = (host if location == "baseline" else samples[-1])["thermal"]
                    if value == "missing":
                        del thermal["throttle_discovery"]
                    else:
                        thermal["throttle_discovery"] = value
                    with self.assertRaisesRegex(Invalid, "thermal|throttle"):
                        campaign = synthetic_pilot(parent, limit=1, policy=policy, observations=(host, samples))
                        load(campaign.path)

    def test_sealed_policy_selects_thermal_semantics(self):
        def mixed(samples):
            samples[-1]["thermal"]["throttle_event_counts"] = {"cpu": "8", "extra": "unavailable"}

        for version, policy, status in ((1, POLICY_V1, "INCONCLUSIVE"), (2, POLICY_V2, "FAIL")):
            with self.subTest(version=version):
                parent = self.root / str(version)
                parent.mkdir()
                campaign = synthetic_pilot(parent, mixed, limit=1, policy=policy)
                snapshot = load(campaign.path)
                result = evaluate(snapshot)
                self.assertEqual(result["schema"], f"exp002-pilot-decision-v{version}")
                self.assertEqual(result["evaluator"], policy["evaluator"])
                self.assertEqual(result["status"], status)
                self.assertFalse(result["eligible_for_primary_approval"])
                throttle = next(c for c in result["criteria"] if c["criterion"] == "throttle")
                self.assertEqual(throttle["status"], status)
                self.assertEqual(throttle["availability"], "incomplete")
                if version == 1:
                    self.assertEqual(throttle["observed"], {"max_delta": 0})
                    approval = parent / "approval"
                    approval.write_bytes(canonical(campaign.qualification["approval"]))
                    with self.assertRaisesRegex(Invalid, "current pilot policy"):
                        resume(campaign.path, timed_mode="pilot", approval_path=approval)
                else:
                    self.assertEqual(throttle["observed"]["max_adjacent_increase"], 1)
                    self.assertEqual(throttle["observed"]["unexpected_paths"], 1)
                snapshot.manifest["qualification"]["policy"] = POLICY_V2 if version == 1 else POLICY_V1
                with self.assertRaisesRegex(Invalid, "observation evaluator"):
                    evaluate(snapshot)

    def test_replay_rejects_mixed_unknown_and_unapproved_versions(self):
        campaign = synthetic_pilot(self.root, limit=1)
        manifest = campaign.path / "manifest.json"
        content = document(manifest, 1 << 20)
        for policy in (POLICY_V1, POLICY | {"schema": "unknown"}, POLICY | {"evaluator": None},
                       POLICY | {"evaluator": POLICY_V1["evaluator"]}, POLICY_V1 | {"evaluator": POLICY["evaluator"]}):
            with self.subTest(policy=policy["schema"], evaluator=policy["evaluator"]):
                content["qualification"]["policy"] = policy
                manifest.write_bytes(canonical(content))
                (campaign.path / "SHA256SUMS").write_bytes(checksums(campaign.path, FROZEN))
                with self.assertRaisesRegex(Invalid, "qualification policy|pilot authorization"):
                    load(campaign.path)

    def test_pass_is_synthetic_and_never_admits_primary(self):
        campaign = synthetic_pilot(self.root, policy=POLICY)
        snapshot = load(campaign.path)
        decision = evaluate(snapshot)
        self.assertEqual(decision["status"], "PASS", decision["criteria"])
        self.assertFalse(decision["eligible_for_primary_approval"])
        self.assertEqual(len(decision["inputs"]["active_attempts"]), 14)
        self.assertEqual(canonical(decision), canonical(evaluate(load(campaign.path))))
        path = self.root / "decision"
        path.write_bytes(canonical(decision))
        policy = self.root / "policy"
        policy.write_bytes(canonical(POLICY))
        command = ["primary", "--config", str(EXPERIMENT / "config/primary.json"),
                   "--authorize-timed", "primary", "--pilot-campaign", str(campaign.path),
                   "--policy", str(policy), "--pilot-qualification", str(path),
                   "--output-root", str(self.root), "--server", "missing", "--driver", "missing",
                   "--build-evidence", "missing", "--authorization", "missing"]
        with patch("supervisor.campaign.execute") as launch:
            for entry, pattern in ((decision, "qualifying real pilot"),
                                   (decision | {"eligible_for_primary_approval": True}, "recomputed"),
                                   (decision | {"schema": "exp002-pilot-decision-v1"}, "recomputed"),
                                   (decision | {"evaluator": POLICY_V1["evaluator"]}, "recomputed"),
                                   (decision | {"evaluator": "old"}, "recomputed")):
                path.write_bytes(canonical(entry))
                with patch("sys.stderr", new_callable=io.StringIO) as err:
                    self.assertEqual(main(command), 2)
                    self.assertIn(pattern, err.getvalue())
            launch.assert_not_called()

    def test_failed_decision_is_published_exclusively(self):
        def throttle(samples):
            samples[-1]["thermal"]["throttle_event_counts"]["cpu"] = "8"
        campaign = synthetic_pilot(self.root, throttle)
        destination = self.root / "decision"
        command = ["qualify", "--campaign", str(campaign.path), "--output", str(destination)]
        with patch("sys.stdout"), patch("sys.stderr"):
            self.assertEqual(analyze.main(command), 1)
            self.assertEqual(analyze.main(command), 2)
        self.assertEqual(document(destination)["status"], "FAIL")

    def test_inconclusive_missing_telemetry(self):
        def missing(samples):
            samples[-1]["controls"]["mains"] = "unavailable"
        snapshot = load(synthetic_pilot(self.root, missing).path)
        result = evaluate(snapshot)
        self.assertEqual(result["status"], "INCONCLUSIVE")
        criteria = {entry["criterion"]: entry for entry in result["criteria"]}
        self.assertEqual(criteria["controls"]["availability"], "incomplete")
        self.assertFalse(result["eligible_for_primary_approval"])

    def test_incomplete_pilot_cannot_qualify(self):
        result = evaluate(load(synthetic_pilot(self.root, limit=13).path))
        self.assertEqual(result["status"], "INCONCLUSIVE")
        self.assertIsNone(result["projection"])

    def test_legacy_pilot_inspectable_but_cannot_qualify(self):
        snapshot = load(complete(self.root, mode="pilot").path)
        self.assertTrue(snapshot.validation["complete"])
        with self.assertRaisesRegex(Invalid, "sealed, bound pilot"):
            evaluate(snapshot)

    def test_verified_failure_is_preserved_without_promoting_remaining_runs(self):
        config, schedule, provenance, boundary, build, approval = recorded_inputs(self.root)
        host, samples = environment(POLICY_V2)
        campaign = Campaign.initialize(self.root, config, schedule, provenance, host,
                                       qualification={"build": build, "policy": POLICY_V2,
                                                      "approval": approval | {"policy_sha256": identity(POLICY_V2)}})
        campaign.session_start(1, boundary)
        attempt(campaign, config, schedule["runs"][0], status="invalid_driver_report",
                samples=samples, elapsed_ms=20001)
        campaign.session_end(1, "invalid_driver_report", "synthetic invalid report", boundary)
        result = evaluate(load(campaign.path))
        self.assertEqual(result["status"], "FAIL")
        self.assertFalse(result["eligible_for_primary_approval"])

    def test_seal_binds_operator_and_policy(self):
        campaign = synthetic_pilot(self.root, limit=1)
        manifest = campaign.path / "manifest.json"
        content = document(manifest, 1 << 20)
        content["qualification"]["approval"]["operator"] = "changed"
        manifest.write_bytes(canonical(content))
        (campaign.path / "SHA256SUMS").write_bytes(checksums(campaign.path, FROZEN))
        with self.assertRaisesRegex(Invalid, "sealed authorization"):
            load(campaign.path)

    def test_resume_requires_original_approval_and_real_evidence(self):
        campaign = synthetic_pilot(self.root, limit=1, policy=POLICY)
        approval = self.root / "approval"
        original = campaign.qualification["approval"]
        before = campaign.events.read_bytes()
        with patch("supervisor.campaign.execute") as launch:
            with self.assertRaisesRegex(Invalid, "timed execution is gated"):
                resume(campaign.path)
            for record, message in ((original | {"operator": "another"}, "original pilot authorization"),
                                    (original, "synthetic authorization")):
                approval.write_bytes(canonical(record))
                with self.assertRaisesRegex(Invalid, message):
                    resume(campaign.path, timed_mode="pilot", approval_path=approval)
            launch.assert_not_called()
        self.assertEqual(campaign.events.read_bytes(), before)
