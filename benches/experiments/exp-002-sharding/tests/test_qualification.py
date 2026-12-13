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
from supervisor.artifacts import Campaign, FROZEN, checksums, document
from supervisor.campaign import match_current, release_build, resume
from supervisor.cli import main
from supervisor.configuration import GIB, Invalid, canonical, identity
from supervisor.qualification import (POLICY, SYNTHETIC, authorization, binding, build_record,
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


def environment():
    frequency = {name: {"policy0": setting} for name, setting in
                 (("governor", "powersave"), ("driver", "test"), ("minimum_khz", "100"),
                  ("maximum_khz", "1000"))}
    supply = {"type": {"/test/type": "Mains"}, "online": {"/test/online": "1"}, "status": "unavailable"}
    thermal = {"zone_type": {"/cpu/type": "x86_pkg_temp"}, "millidegree_celsius": {"/cpu/temp": "50000"},
               "hwmon_millidegree_celsius": "unavailable", "throttle_event_counts": {"cpu": "7"}}
    host = dict.fromkeys(("os", "kernel", "architecture", "os_release", "cpu_model", "physical_topology",
                          "byte_order", "limits", "cgroups"), SYNTHETIC)
    host.update(frequency_policy=frequency, power_supply=supply, thermal=thermal,
                load_1_5_15_minutes=["1.000", "1.000", "1.000"], platform_profile="balanced",
                memory=MEMORY, disks=DISKS, logical_cpus=4, affinity_cpu_ids=[0, 1, 2, 3],
                server_workers_requested=16, driver_workers_scheduled=[4, 8])
    sample = SAMPLES[0] | {"thermal": thermal, "controls": controls(frequency, supply, "balanced"),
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


def synthetic_pilot(root, change=None, limit=14):
    config, schedule, provenance, boundary, build, approval = recorded_inputs(root)
    host, samples = environment()
    if change:
        change(samples)
    campaign = Campaign.initialize(root, config, schedule, provenance, host,
                                   qualification=binding(build, POLICY, approval))
    campaign.session_start(1, boundary)
    for row in schedule["runs"][:limit]:
        attempt(campaign, config, row, counts=100, change_report=stable_report, samples=samples, elapsed_ms=20001)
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
            host, samples = environment()
            samples[-1]["cooldown_ms"] = milliseconds
            samples[-1]["thermal"]["millidegree_celsius"]["/cpu/temp"] = temperature
            samples[-1]["thermal"]["throttle_event_counts"]["cpu"] = reading
            observations = Observations(host)
            observations.attempt({}, samples, dict.fromkeys(
                ("driver.stdout", "server.stdout", "driver.stderr", "server.stderr"), 1), True)
            self.assertEqual((observations.states["throttle"], observations.states["cooldown"]), expected)

    def test_load_frequency_ac_and_missing_platform(self):
        host, samples = environment()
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
            host, samples = environment()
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


class RecordTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.build, self.approval = recorded_inputs(self.root)[-2:]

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

    def test_pass_is_synthetic_and_never_admits_primary(self):
        campaign = synthetic_pilot(self.root)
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
        host, samples = environment()
        campaign = Campaign.initialize(self.root, config, schedule, provenance, host,
                                       qualification=binding(build, POLICY, approval))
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
        campaign = synthetic_pilot(self.root, limit=1)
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
