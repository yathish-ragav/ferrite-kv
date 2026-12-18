"""Passive admission under injected clocks and observations. Never launch a workload."""

from contextlib import closing
from copy import deepcopy
from pathlib import Path
import signal
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from _synthetic import DISKS, MEMORY, STAMP, fingerprints
from _preparation import Clock, samples, split_host
from test_qualification import environment, recorded_inputs, synthetic_pilot
from analysis.evidence import load
from analysis.qualification import evaluate, projection
from supervisor import campaign, lifecycle, readiness, resources, storage, validation
from supervisor.artifacts import Campaign, MAX_LINE, document, records
from supervisor.configuration import GIB, Invalid, canonical, identity
from supervisor.qualification import (POLICY, POLICY_V1, POLICY_V2, PREPARATION, STORAGE,
                                      authorization, binding)
from supervisor.readiness import FAIL, NS, PASS, UNCERTAIN, guard_status, scheduled


def temperature(item, value):
    item["thermal"]["millidegree_celsius"]["/cpu/temp"] = str(value)


def zone(root, index, kind="other"):
    directory = root / f"class/thermal/thermal_zone{index:02d}"
    directory.mkdir(parents=True)
    (directory / "type").write_text(kind)
    (directory / "temp").write_text("50000")
    return directory


class ZoneDiscoveryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        sysfs = patch.object(resources, "SYS", self.root)
        sysfs.start()
        self.addCleanup(sysfs.stop)
        self.package = zone(self.root, 0, "x86_pkg_temp")
        host, _ = environment()
        self.static, self.item = split_host(host)

    def status(self, zones):
        self.item["thermal"].update(zones)
        return readiness.readiness(samples(self.item), self.static)

    def test_complete_and_hidden_second_package(self):
        for i in reversed(range(1, 64)):
            zone(self.root, i)
        complete = resources.thermal_zones()
        self.assertEqual(complete["zone_discovery"], "complete")
        self.assertEqual(len(complete["zone_type"]), 64)
        self.assertEqual(self.status(complete), PASS)
        zone(self.root, 64, "x86_pkg_temp")
        with patch.object(resources, "text", wraps=resources.text) as read:
            overflow = resources.thermal_zones()
        self.assertEqual(read.call_count, 128)
        self.assertEqual(overflow, complete | {"zone_discovery": "truncated"})
        self.assertEqual(self.status(overflow), UNCERTAIN)

    def test_partial_scan_error_and_directory_limit(self):
        def interrupted():
            yield self.package
            raise PermissionError

        with patch.object(resources.os, "scandir", return_value=closing(interrupted())):
            partial = resources.thermal_zones()
        self.assertEqual(partial["zone_discovery"], "unknown")
        self.assertEqual(partial["zone_type"], {str(self.package / "type"): "x86_pkg_temp"})
        self.assertEqual(self.status(partial), UNCERTAIN)
        with patch.object(resources.os, "scandir", side_effect=PermissionError):
            empty = resources.thermal_zones()
        self.assertEqual(empty["zone_discovery"], "unknown")
        self.assertEqual(self.status(empty), UNCERTAIN)
        (self.package.parent / "other").touch()
        with patch.object(resources, "MAX_CPUS", 1):
            self.assertEqual(resources.thermal_zones()["zone_discovery"], "unknown")

    def test_missing_unreadable_and_unpaired_attributes(self):
        other = zone(self.root, 1)
        for key, attr in (("zone_type", "type"), ("millidegree_celsius", "temp")):
            path = other / attr
            original = path.read_text()
            path.unlink()
            reading = resources.thermal_zones()
            self.assertEqual(reading[key][str(path)], "unavailable")
            self.assertEqual(self.status(reading), UNCERTAIN)
            reading[key].pop(str(path))
            self.assertEqual(self.status(reading), UNCERTAIN)
            path.write_text(original)
        reading = resources.thermal_zones()
        reading["millidegree_celsius"][str(self.root / "temp")] = reading["millidegree_celsius"].pop(
            str(other / "temp"))
        self.assertEqual(self.status(reading), UNCERTAIN)
        (other / "type").write_text("x86_pkg_temp")
        self.assertEqual(self.status(resources.thermal_zones()), UNCERTAIN)


class ControlDiscoveryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        sysfs = patch.object(resources, "SYS", root)
        sysfs.start()
        self.addCleanup(sysfs.stop)
        self.cpu = root / "devices/system/cpu/cpufreq"
        self.power = root / "class/power_supply"
        self.static, self.item = split_host(environment()[0])

    def device(self, i, online="1"):
        for base, attributes in (
                (self.cpu, {"scaling_governor": "powersave", "scaling_driver": "test",
                            "scaling_min_freq": "100", "scaling_max_freq": "1000"}),
                (self.power, {"type": "Mains", "online": online})):
            directory = base / f"policy{i:02d}"
            directory.mkdir(parents=True)
            for name, value in attributes.items():
                (directory / name).write_text(value)

    def reading(self):
        return self.item | {"frequency_policy": resources.frequency_policy(), "power_supply": resources.power()}

    def status(self, item):
        return readiness.readiness(samples(item), self.static)

    def test_complete_then_changed_governor(self):
        self.device(0)
        before = self.reading()
        self.assertEqual(self.status(before), PASS)
        (self.cpu / "policy00/scaling_governor").write_text("performance")
        rows = samples(before)
        rows[-1]["observation"] = self.reading()
        self.assertEqual(readiness.readiness(rows, self.static), FAIL)

    def test_omitted_governor_and_only_online_supply(self):
        for i in reversed(range(64)):
            self.device(i, "0")
        before = self.reading()
        self.assertEqual(self.status(before), FAIL)
        self.device(64)
        with patch.object(resources, "text", wraps=resources.text) as read:
            after = self.reading()
        self.assertEqual(read.call_count, 64 * 7)
        for key in ("frequency_policy", "power_supply"):
            self.assertEqual(after[key], before[key] | {"discovery": "truncated"})
            self.assertEqual(self.status(self.item | {key: after[key]}), UNCERTAIN)
        (self.cpu / "policy64/scaling_governor").write_text("performance")
        self.assertEqual(self.reading(), after)
        controls = readiness.reading_controls(after)
        self.assertEqual(controls["frequency_sha256"], "unavailable")
        self.assertEqual(controls["mains"], "unavailable")

    def test_partial_enumeration_and_scan_limit(self):
        self.device(0, "0")
        def partial(directory):
            yield directory / "policy00"
            raise PermissionError
        with patch.object(resources.os, "scandir", side_effect=lambda d: closing(partial(d))):
            item = self.reading()
        for key in ("frequency_policy", "power_supply"):
            self.assertEqual(item[key]["discovery"], "unknown")
            self.assertEqual(self.status(self.item | {key: item[key]}), UNCERTAIN)
        self.device(1)
        with patch.object(resources, "MAX_CPUS", 1):
            self.assertEqual(resources.power()["discovery"], "unknown")
            self.assertEqual(resources.frequency_policy()["discovery"], "unknown")

    def test_missing_attributes_and_mismatched_inventory(self):
        self.device(0, "0")
        self.device(1)
        for path in (self.power / "policy01/type", self.power / "policy01/online",
                     self.cpu / "policy01/scaling_driver"):
            raw = path.read_text()
            path.unlink()
            self.assertEqual(self.status(self.reading()), UNCERTAIN)
            path.write_text(raw)
        item = self.reading()
        del item["frequency_policy"]["driver"][str(self.cpu / "policy00/scaling_driver")]
        self.assertEqual(self.status(item), UNCERTAIN)

    def test_control_metadata_required_and_bounded(self):
        self.device(0)
        for key in ("frequency_policy", "power_supply"):
            for state in (None, "partial", "truncated"):
                item = self.reading()
                if state is None:
                    del item[key]["discovery"]
                else:
                    item[key]["discovery"] = state
                with self.assertRaises(Invalid):
                    self.status(item)

    def test_incomplete_policy_does_not_mask_offline_mains(self):
        self.device(0, "0")
        item = self.reading()
        item["frequency_policy"]["discovery"] = "unknown"
        self.assertEqual(self.status(item), FAIL)


class SamplingTests(unittest.TestCase):
    def setUp(self):
        host, attempt = environment()
        self.static, self.item = split_host(host)
        self.guard = attempt[0]
        self.rows = samples(self.item)

    def status(self):
        return readiness.readiness(self.rows, self.static)

    def test_absolute_targets_include_endpoints_without_drift(self):
        clock = Clock()

        def observe():
            clock.now += 900 * NS
            return self.item

        self.rows = list(scheduled(observe, lambda: None, clock, clock.sleep))
        self.assertEqual([r["target_ms"] for r in self.rows], list(range(0, 120001, 5000)))
        for row in self.rows:
            self.assertEqual(row["start_ns"], (1000 + row["target_ms"]) * NS)
            self.assertEqual(row["end_ns"], row["start_ns"] + 900 * NS)
        self.assertEqual(self.status(), PASS)

    def test_lateness_gap_chronology_and_no_early_endpoint(self):
        last = self.rows[-1]
        last["end_ns"] += 1000 * NS
        self.assertEqual(last["end_ns"] - self.rows[-2]["end_ns"], 6000 * NS)
        self.assertEqual(self.status(), PASS)
        last["end_ns"] += 1
        self.assertEqual(self.status(), UNCERTAIN)
        last["end_ns"] = last["start_ns"] - 1
        self.assertEqual(self.status(), UNCERTAIN)
        last["start_ns"] -= 1
        self.assertEqual(self.status(), UNCERTAIN)
        self.rows.pop()
        self.assertEqual(self.status(), UNCERTAIN)
        self.rows.pop(2)
        with self.assertRaises(Invalid):
            self.status()

    def test_late_wakeup_and_slow_collection_never_catch_up(self):
        for delayed in (False, True):
            clock = Clock()
            def observe():
                if delayed:
                    clock.sleep(1.001)
                return self.item
            rows = list(scheduled(observe, lambda: None, clock, lambda _: clock.sleep(11)))
            self.assertEqual(len(rows), 1)
            self.assertEqual(readiness.readiness(rows, self.static), UNCERTAIN)

    def test_guard_bound_to_one_seal(self):
        end = self.rows[-1]["end_ns"]
        record = {"preparation_sha256": "1"*64, "attempt_ns": end, "start_ns": end, "end_ns": end,
                  "admission_ns": end, "status": PASS}
        with self.assertRaisesRegex(Invalid, "launch preparation binding"):
            readiness.validate_launch(record, self.rows, "2"*64, self.guard, {"status": "valid"})
        with self.assertRaisesRegex(Invalid, "missing launch guard"):
            readiness.validate_launch(None, self.rows, "1"*64, self.guard, {"status": "valid", "processes": {}})

    def test_guard_completion_is_relative_to_attempt_start(self):
        end = self.rows[-1]["end_ns"]
        origin = end + 10 * NS
        deadline = end + 5000 * NS
        record = {"preparation_sha256": "1"*64, "attempt_ns": origin, "start_ns": origin + NS,
                  "end_ns": origin + 2_500_000, "admission_ns": deadline, "status": PASS}
        outcome = {"status": "valid", "elapsed_ms": 20001}

        def validate(elapsed, **changes):
            return readiness.validate_launch(record | changes, self.rows, "1"*64,
                                             self.guard | {"elapsed_ms": elapsed}, outcome)

        self.assertEqual(validate(2), PASS)
        self.assertEqual(validate(3, end_ns=record["end_ns"] + 1), PASS)
        for elapsed in (1, 3, 12, 6000, True):
            with self.subTest(elapsed=elapsed), self.assertRaisesRegex(Invalid, "launch observation time"):
                validate(elapsed)
        for changes in ({"admission_ns": deadline + 1}, {"start_ns": origin - 1},
                        {"admission_ns": record["end_ns"] - 1}, {"attempt_ns": end - 1}):
            with self.subTest(changes=changes), self.assertRaises(Invalid):
                validate(2, **changes)

    def test_final_seven_only(self):
        temperature(self.rows[17]["observation"], 89000)
        temperature(self.rows[18]["observation"], 45000)
        self.assertEqual(self.status(), PASS)
        temperature(self.rows[18]["observation"], 44999)
        self.assertEqual(self.status(), FAIL)

    def test_independent_counter_increase_dominates_missing_or_reset(self):
        for row in self.rows:
            row["observation"]["thermal"]["throttle_event_counts"]["b"] = "8"
        self.rows[2]["observation"]["thermal"]["throttle_event_counts"] = {"b": "3"}
        self.rows[3]["observation"]["thermal"]["throttle_event_counts"] = {"cpu": "8"}
        self.assertEqual(self.status(), FAIL)

    def test_incomplete_counter_maps_never_pass(self):
        for counts, discovery in (({}, "complete"), ({"cpu": "7"}, "unknown"),
                                  ({"cpu": "unavailable"}, "complete"), ("unavailable", "complete"),
                                  ({"new": "7"}, "complete"),
                                  ({str(i): "7" for i in range(64)}, "truncated")):
            with self.subTest(discovery=discovery, counts=counts):
                self.rows[3]["observation"]["thermal"].update(throttle_event_counts=counts,
                                                             throttle_discovery=discovery)
                self.assertEqual(self.status(), UNCERTAIN)
        self.rows[-1]["observation"]["thermal"]["throttle_event_counts"]["cpu"] = "6"
        self.rows[3]["observation"] = deepcopy(self.item)
        self.assertEqual(self.status(), UNCERTAIN)

    def test_temperature_and_sensor_identity(self):
        item = self.rows[7]["observation"]
        temperature(item, "unavailable")
        self.assertEqual(self.status(), UNCERTAIN)
        item["thermal"].update(zone_type={"/other/type": "x86_pkg_temp"},
                               millidegree_celsius={"/other/temp": "50000"})
        self.assertEqual(self.status(), FAIL)

    def test_controls_and_endpoint_load(self):
        for key, value, expected in (
                ("platform_profile", "quiet", FAIL), ("platform_profile", "unavailable", UNCERTAIN),
                ("power_supply", self.item["power_supply"] | {"online": {"/test/online": "0"}}, FAIL),
                ("power_supply", self.item["power_supply"] | {"online": "unavailable"}, UNCERTAIN),
                ("frequency_policy", self.item["frequency_policy"] | {"driver": "unavailable"}, UNCERTAIN),
                ("frequency_policy", self.item["frequency_policy"] | {"driver": {"/policy0/scaling_driver": "new"}}, FAIL)):
            with self.subTest(key=key, expected=expected):
                self.rows[1]["observation"] = self.item | {key: value}
                self.assertEqual(self.status(), expected)
        self.rows[1]["observation"] = self.item | {"load_1_5_15_minutes": ["8.000"] * 3}
        for load, result in (("1.000", PASS), ("1.001", FAIL), ("unavailable", UNCERTAIN)):
            self.rows[-1]["observation"]["load_1_5_15_minutes"] = [load] * 3 if load != "unavailable" else load
            self.assertEqual(self.status(), result)

    def test_resources_at_start_during_and_endpoint(self):
        for index, floor in ((0, 4), (12, 2), (24, 4)):
            for delta, status in ((0, PASS), (-1, FAIL)):
                self.rows[index]["observation"]["memory"]["available_bytes"] = floor * GIB + delta
                self.assertEqual(self.status(), status)
            self.rows[index]["observation"]["memory"] = deepcopy(MEMORY)
        item = self.rows[7]["observation"]
        item["memory"]["swap_total_bytes"] = 1
        self.assertEqual(self.status(), FAIL)
        item["memory"]["swap_total_bytes"] = 0
        for free, status in ((3 * GIB, PASS), (3 * GIB - 1, FAIL), ("unavailable", UNCERTAIN)):
            item["disks"]["repository"]["available_bytes"] = free
            self.assertEqual(self.status(), status)

    def test_guard_chronology_range_and_controls(self):
        end = self.rows[-1]["end_ns"]
        limit = end + 5000 * NS
        for start, done, admitted, result in ((end, limit, limit, PASS), (end, limit, limit+1, UNCERTAIN),
                                               (end, limit+1, limit+1, UNCERTAIN), (end, end-1, end, UNCERTAIN),
                                               (end-1, end, end, UNCERTAIN)):
            sample = self.guard | {"elapsed_ms": round((done - end) / NS)}
            self.assertEqual(guard_status(self.rows, sample, end, start, done, admitted), result)
        temperature(self.rows[18]["observation"], 45000)
        temperature(self.guard, 50001)
        self.assertEqual(guard_status(self.rows, self.guard, end, end, end, end), FAIL)
        temperature(self.guard, 50000)
        self.guard["controls"]["platform_profile"] = "unavailable"
        self.assertEqual(guard_status(self.rows, self.guard, end, end, end, end), UNCERTAIN)
        self.guard["thermal"]["throttle_event_counts"]["cpu"] = "8"
        self.assertEqual(guard_status(self.rows, self.guard, end, end, end, end), FAIL)


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        stream = patch("supervisor.validation.workload_fingerprints", side_effect=fingerprints)
        stream.start()
        self.addCleanup(stream.stop)

    def test_sealed_synthetic_v3_replay_and_projection(self):
        pilot = synthetic_pilot(self.root, policy=POLICY)
        snapshot = load(pilot.path)
        result = evaluate(snapshot)
        self.assertEqual(result["schema"], "exp002-pilot-decision-v3")
        self.assertEqual(result["status"], PASS)
        self.assertEqual(result["evaluator"], "exp002-evaluator-v3")
        self.assertFalse(result["eligible_for_primary_approval"])
        self.assertEqual(canonical(result), canonical(evaluate(load(pilot.path))))
        self.assertEqual(result["projection"]["required_bytes"] -
                         projection(snapshot.observations.runs, POLICY_V2)["required_bytes"], 27 * 65536)
        self.assertNotIn("thermal", snapshot.manifest["host"])
        self.assertEqual(snapshot.observations.baseline_temp, 50000)
        self.assertEqual(snapshot.observations.guards, [PASS])
        self.assertEqual(identity(PREPARATION), "0835d790ce7667959e222bc19bbf49af12ebfdd8b445a244b08b9e59f2ca5cb3")
        self.assertEqual(identity(POLICY), "c0b8dd393407900eeda90fbb3d83bf3a6fdd01552d7fcc33fc8c14348226dbc4")

    def test_sealed_guard_rejects_six_second_first_sample_at_endpoint(self):
        def delayed(stream):
            for item in stream:
                item["elapsed_ms"] = max(6000, item["elapsed_ms"])
        pilot = synthetic_pilot(self.root, delayed, limit=1, policy=POLICY)
        with self.assertRaisesRegex(Invalid, "launch observation time"):
            load(pilot.path)

    def test_sealed_zone_metadata_is_policy_bound(self):
        for policy, state in ((POLICY, None), (POLICY, "partial"), (POLICY, "truncated"),
                              (POLICY_V2, "complete"), (POLICY_V1, "complete")):
            with self.subTest(policy=policy["schema"], state=state):
                root = self.root / f'{policy["schema"]}-{state}'
                root.mkdir()
                host, stream = environment(policy)
                thermal = stream[-1]["thermal"]
                if state is None:
                    del thermal["zone_discovery"]
                else:
                    thermal["zone_discovery"] = state
                pilot = synthetic_pilot(root, policy=policy, limit=1, observations=(host, stream))
                with self.assertRaisesRegex(Invalid, "thermal|zone"):
                    load(pilot.path)

    def test_incomplete_cooldown_zone_inventory_cannot_qualify(self):
        def incomplete(stream):
            stream[-1]["thermal"]["zone_discovery"] = "unknown"
        pilot = synthetic_pilot(self.root, incomplete, policy=POLICY)
        snapshot = load(pilot.path)
        self.assertEqual(snapshot.observations.states["cooldown"], UNCERTAIN)
        self.assertEqual(evaluate(snapshot)["status"], UNCERTAIN)

    def test_sealed_control_metadata_missing_or_contradictory(self):
        for key in ("frequency_discovery", "power_discovery"):
            for state in (None, "unknown", "truncated", "partial"):
                root = self.root / f"{key}-{state}"
                root.mkdir()
                host, stream = environment()
                if state is None:
                    del stream[-1]["controls"][key]
                else:
                    stream[-1]["controls"][key] = state
                pilot = synthetic_pilot(root, policy=POLICY, limit=1, observations=(host, stream))
                with self.assertRaisesRegex(Invalid, "control"):
                    load(pilot.path)

    def test_complete_v2_is_still_replayable(self):
        pilot = synthetic_pilot(self.root, policy=POLICY_V2)
        result = evaluate(load(pilot.path))
        self.assertEqual(result["schema"], "exp002-pilot-decision-v2")
        self.assertEqual(result["status"], PASS)
        self.assertFalse(result["eligible_for_primary_approval"])
        self.assertNotIn("preparation", [item["criterion"] for item in result["criteria"]])
        self.assertEqual(result["projection"]["reserve_bytes"], 20709376)

    def test_old_execution_authorizations_unusable(self):
        for policy in POLICY_V1, POLICY_V2:
            parent = self.root / policy["schema"]
            parent.mkdir()
            pilot = synthetic_pilot(parent, limit=1, policy=policy)
            bundle = pilot.qualification
            approval = parent / "approval"
            approval.write_bytes(canonical(bundle["approval"]))
            with self.assertRaises(Invalid):
                binding(bundle["build"], POLICY, bundle["approval"])
            with self.assertRaisesRegex(Invalid, "current pilot policy"):
                campaign.resume(pilot.path, timed_mode="pilot", approval_path=approval)
            self.assertEqual(evaluate(load(pilot.path))["evaluator"], policy["evaluator"])

    def test_seal_prefix_missing_and_tampered(self):
        pilot = synthetic_pilot(self.root, policy=POLICY, limit=1)
        seal = pilot.seals / "p0001.json"
        data = seal.read_bytes()
        seal.write_bytes(canonical(document(seal) | {"events_sha256": "0" * 64}))
        with self.assertRaisesRegex(Invalid, "checksum seal"):
            load(pilot.path)
        seal.unlink()
        with self.assertRaises(OSError):
            load(pilot.path)
        seal.write_bytes(data)
        pilot.events.write_bytes(pilot.events.read_bytes().replace(b'"50000"', b'"50001"', 1))
        with self.assertRaises(Invalid):
            load(pilot.path)

    def test_binding_rejected_even_with_new_event_hash(self):
        pilot = synthetic_pilot(self.root, policy=POLICY, limit=1)
        events = list(records(pilot.events))
        terminal = events[26]
        self.assertEqual(terminal["kind"], "preparation_end")
        for key, value in (("campaign_id", "other"), ("session", 2), ("policy_sha256", "f"*64),
                           ("provenance_sha256", "f"*64), ("schedule_sha256", "f"*64),
                           ("observations_sha256", "f"*64), ("preparation_policy_sha256", "f"*64)):
            with self.subTest(key=key):
                changed = terminal | {"data": terminal["data"] | {key: value}}
                pilot.events.write_bytes(b"".join(map(canonical, events[:26] + [changed])))
                with self.assertRaisesRegex(Invalid, "sealed preparation"):
                    load(pilot.path)

    def test_exact_storage_and_physical_edges(self):
        reserve = storage.PREPARATION_RESERVE
        self.assertEqual(reserve, 1769472)
        available = 3 * GIB + storage.physical_reserve(self.root, reserve)
        used = storage.Retained(STORAGE["budget_bytes"] - reserve, 0)
        storage.admit(self.root, STORAGE, used, available, 3 * GIB, reserve)
        for free, size in ((available-1, used.logical_bytes), (available, used.logical_bytes+1)):
            with self.assertRaises(storage.StorageSuspended):
                storage.admit(self.root, STORAGE, storage.Retained(size, 0), free, 3 * GIB, reserve)


class LifecycleTests(unittest.TestCase):
    """Exercise both production entry points against nonexistent, test-only images."""

    def stub(self, target, **kwargs):
        handle = patch(target, **kwargs)
        self.addCleanup(handle.stop)
        return handle.start()

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.clock = Clock()
        self.config, self.plan, self.prov, _, build, simulated = recorded_inputs(self.root)
        # Mimic only the release envelope. No matching source, images or operator exist.
        build["kind"] = "release"
        build["source"]["branch"] = "m2/command-storage"
        build["build"]["evidence_kind"] = "recorded-recipe"
        self.path = Path(simulated["destination"])
        approval = authorization(build, "pilot", self.path, "test-fixture", STAMP)
        for name, value in (("build", build), ("policy", POLICY), ("approval", approval)):
            (self.root / name).write_bytes(canonical(value))
        self.args = SimpleNamespace(output_root=self.root, server="/synthetic/server", driver="/synthetic/driver",
                                    authorize_timed="pilot", authorization=self.root / "approval",
                                    build_evidence=self.root / "build", policy=self.root / "policy")
        host, telemetry = environment()
        static, self.reading = split_host(host)
        self.guard = telemetry[0]
        self.spawn = self.stub("subprocess.Popen", side_effect=OSError("simulated launch boundary"))
        self.stub("supervisor.campaign.utc", return_value=STAMP)
        self.stub("supervisor.campaign.capture", return_value=self.prov)
        self.current = self.stub("supervisor.campaign.verify_current", return_value=self.prov)
        self.stub("supervisor.campaign.source", return_value=self.prov["source"])
        self.images = self.stub("supervisor.campaign.verify_executables")
        self.prepare_streams = campaign.prepare_streams
        self.streams = self.stub("supervisor.campaign.prepare_streams")
        self.stub("supervisor.campaign.static_host", return_value=static)
        self.stub("supervisor.campaign.memory", return_value=MEMORY)
        self.disk = self.stub("supervisor.campaign.disks", return_value=DISKS)
        self.collect = self.stub("supervisor.campaign.collect", side_effect=lambda _: deepcopy(self.reading))
        self.stub("supervisor.campaign.scheduled",
                  side_effect=lambda read, poll: scheduled(read, poll, self.clock, self.clock.sleep))
        self.stub("supervisor.campaign.LaunchGuard",
                  side_effect=lambda *args: lifecycle.LaunchGuard(*args, clock=self.clock))
        self.stub("supervisor.lifecycle.time").monotonic.side_effect = lambda: self.clock() / 1_000_000_000
        self.stub("supervisor.lifecycle.sample", side_effect=lambda *a, **k: deepcopy(self.guard))
        self.stub("supervisor.lifecycle.controls", side_effect=lambda *a: self.guard["controls"])
        for name in ("power", "frequency_policy", "platform_profile"):
            self.stub("supervisor.lifecycle." + name)

    def new(self):
        return campaign.new_pilot(self.args, self.config, self.plan, lambda _: None)

    def resume(self):
        return campaign.resume(self.path, timed_mode="pilot", approval_path=self.args.authorization)

    def events(self):
        return list(records(self.path / "events.jsonl"))

    def test_pass_sealed_before_first_spawn_and_exact_budget(self):
        checks = []
        def verify(*_):
            checks.append(self.collect.call_count)
            if len(checks) == 2:
                self.clock.sleep(5)

        self.images.side_effect = verify
        def boundary(*args, **kwargs):
            self.assertTrue((self.path / "seals/p0001.json").is_file())
            self.assertEqual(self.events()[-1]["kind"], "attempt_start")
            self.assertEqual(self.events()[-2]["data"]["status"], PASS)
            self.assertEqual(self.current.call_count, 2)
            self.assertIn(25, checks)
            raise OSError("mock child")
        self.spawn.side_effect = boundary
        self.assertEqual(self.new(), "execution_failure")
        self.spawn.assert_called_once()
        self.assertEqual(load(self.path).observations.guards, [PASS])

    def test_metadata_and_collection_use_one_attempt_clock(self):
        start = Campaign.start
        def delayed(instance, *args):
            self.clock.sleep(0.005)
            return start(instance, *args)
        def observed(*args, **kwargs):
            self.clock.sleep(0.002)
            return deepcopy(self.guard)
        self.stub("supervisor.lifecycle.sample", side_effect=observed)
        with patch.object(Campaign, "start", delayed):
            self.assertEqual(self.new(), "execution_failure")
        self.spawn.assert_called_once()
        path, = (self.path / "attempts").glob("*/*/outcome.json")
        record = document(path)["launch"]
        self.assertEqual(record["start_ns"] - record["attempt_ns"], 5 * NS)
        self.assertEqual(record["end_ns"] - record["start_ns"], 2 * NS)
        self.assertEqual(next(records(path.parent / "resources.jsonl"))["elapsed_ms"], 7)
        self.assertEqual(load(self.path).observations.guards, [PASS])

    def test_final_admission_one_ns_late_replays_denial(self):
        verify = Campaign.verify_preparation
        def delayed(instance, *args):
            verify(instance, *args)
            self.clock.now += 5000 * NS + 1
        with patch.object(Campaign, "verify_preparation", delayed):
            self.assertEqual(self.new(), "readiness_inconclusive")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.guards, [UNCERTAIN])

    def test_verification_work_makes_launch_stale(self):
        def delay(*_):
            if self.collect.call_count == 25 and self.images.call_count == 2:
                self.clock.now += 5000 * NS + 1
        self.images.side_effect = delay
        self.assertEqual(self.new(), "readiness_inconclusive")
        self.spawn.assert_not_called()
        self.assertEqual(self.collect.call_count, 25)
        self.assertEqual(load(self.path).observations.guards, [UNCERTAIN])

    def test_rejected_guard_temperature(self):
        temperature(self.guard, 55001)
        self.assertEqual(self.new(), "readiness_failed")
        self.spawn.assert_not_called()
        snapshot = load(self.path)
        self.assertEqual(snapshot.observations.baseline_temp, 50000)
        self.assertEqual(snapshot.observations.guards, [FAIL])
        self.assertEqual(evaluate(snapshot)["status"], FAIL)

    def test_rejected_guard_counter(self):
        self.guard["thermal"]["throttle_event_counts"] = {"cpu": "8", "other": "unavailable"}
        self.assertEqual(self.new(), "readiness_failed")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.guards, [FAIL])

    def test_rejected_guard_reset(self):
        self.guard["thermal"]["throttle_event_counts"]["cpu"] = "6"
        self.assertEqual(self.new(), "readiness_inconclusive")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.guards, [UNCERTAIN])

    def test_rejected_preparation_is_exclusive_retained_and_accounted(self):
        self.reading["power_supply"]["online"]["/test/online"] = "0"
        self.assertEqual(self.new(), "readiness_failed")
        before = self.events()
        self.assertEqual(len(before), 28)
        self.assertEqual(before[-2]["data"]["status"], FAIL)
        self.assertEqual(list((self.path / "attempts").iterdir()), [])
        snapshot = load(self.path)
        self.assertEqual(evaluate(snapshot)["status"], FAIL)
        self.assertEqual(snapshot.validation["retained_logical_bytes"],
                         sum(p.stat().st_size for p in self.path.rglob("*") if p.is_file()))
        with self.assertRaises(Invalid):
            self.new()
        with self.assertRaises(Invalid):
            self.resume()
        self.assertEqual(before, self.events())
        self.spawn.assert_not_called()

    def test_incomplete_sample_never_launches(self):
        self.reading["thermal"]["throttle_discovery"] = "unknown"
        self.assertEqual(self.new(), "readiness_inconclusive")
        self.assertEqual(evaluate(load(self.path))["status"], UNCERTAIN)
        self.spawn.assert_not_called()

    def test_sealed_unknown_power_prevents_offline_conclusion(self):
        self.reading["power_supply"].update(discovery="unknown", online={"/test/online": "0"})
        self.assertEqual(self.new(), "readiness_inconclusive")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.preparations, [UNCERTAIN])

    def test_sealed_truncated_frequency_guard_denied(self):
        self.guard["controls"].update(frequency_discovery="truncated", frequency_sha256="unavailable")
        self.assertEqual(self.new(), "readiness_inconclusive")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.guards, [UNCERTAIN])

    def test_sealed_zone_overflow_denies_preparation(self):
        for index in range(65):
            zone(self.root, index, "x86_pkg_temp" if index in (0, 64) else "other")
        with patch.object(resources, "SYS", self.root):
            self.reading["thermal"].update(resources.thermal_zones())
        self.assertEqual(self.new(), "readiness_inconclusive")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.preparations, [UNCERTAIN])

    def test_unknown_zone_guard_cannot_establish_identity(self):
        self.guard["thermal"]["zone_discovery"] = "unknown"
        self.assertEqual(self.new(), "readiness_inconclusive")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.guards, [UNCERTAIN])

    def test_zone_gap_preserves_independent_throttle_failure(self):
        self.guard["thermal"]["zone_discovery"] = "unknown"
        self.guard["thermal"]["throttle_event_counts"]["cpu"] = "8"
        self.assertEqual(self.new(), "readiness_failed")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.guards, [FAIL])

    def test_sample_event_exact_size_and_overflow(self):
        def sized(_):
            reading = deepcopy(self.reading)
            row = {"start_ns": self.clock(), "end_ns": self.clock(), "target_ms": 0, "observation": reading}
            instance = Campaign(self.path)
            instance.seq = 1
            padding = {"/path": ""}
            reading["thermal"]["hwmon_millidegree_celsius"] = padding
            size = len(canonical(instance.event_record("preparation_sample", row)))
            padding["/path"] = "x" * (MAX_LINE - size)
            return reading
        self.collect.side_effect = sized
        self.assertEqual(self.new(), "readiness_inconclusive")
        events = self.events()
        self.assertEqual(len(canonical(events[1])), MAX_LINE)
        self.assertEqual(events[-2]["data"]["samples"], 1)
        self.assertEqual(self.collect.call_count, 2)
        self.spawn.assert_not_called()
        self.assertEqual(evaluate(load(self.path))["status"], UNCERTAIN)

    def test_storage_drop_uses_terminal_headroom(self):
        self.reading["disks"]["output"]["available_bytes"] = 3 * GIB
        self.assertEqual(self.new(), "storage_suspended")
        self.assertEqual(load(self.path).validation["terminal_status"], "storage_suspended")
        self.collect.assert_called_once()
        self.spawn.assert_not_called()

    def test_seal_removed_during_verification_blocks_spawn(self):
        def remove(*_):
            if self.images.call_count == 2:
                (self.path / "seals/p0001.json").unlink()
        self.images.side_effect = remove
        self.assertEqual(self.new(), "execution_failure")
        self.spawn.assert_not_called()
        with self.assertRaises(OSError):
            load(self.path)

    def test_provenance_changed_during_descriptor_preparation(self):
        self.current.side_effect = [self.prov, Invalid("changed")]
        self.assertEqual(self.new(), "provenance_mismatch")
        self.collect.assert_not_called()
        self.assertEqual(load(self.path).validation["terminal_status"], "provenance_mismatch")
        self.spawn.assert_not_called()

    def test_suspend_at_final_admission(self):
        def suspend(*args, **kwargs):
            (self.path / "SUSPEND").touch()
            return self.guard
        self.stub("supervisor.lifecycle.sample", side_effect=suspend)
        self.assertEqual(self.new(), "resource_invalid")
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).observations.guards, [UNCERTAIN])

    def test_signal_inside_descriptor_loop(self):
        validation.client_fingerprint.cache_clear()
        self.streams.side_effect = self.prepare_streams
        original = validation.fnv
        def cancelled(state, data):
            if calls.call_count == 3:
                signal.raise_signal(signal.SIGTERM)
            return original(state, data)
        calls = self.stub("supervisor.validation.fnv", side_effect=cancelled)
        self.assertEqual(self.new(), "interrupted")
        self.assertLessEqual(calls.call_count, 5121)
        self.collect.assert_not_called()
        self.spawn.assert_not_called()
        self.assertEqual(load(self.path).validation["terminal_status"], "interrupted")

    def test_cancel_during_sampling_retains_prefix(self):
        def cancel(_):
            signal.raise_signal(signal.SIGINT)
            return self.reading
        self.collect.side_effect = cancel
        self.assertEqual(self.new(), "interrupted")
        self.assertEqual(self.events()[-2]["data"]["samples"], 1)
        self.assertEqual(load(self.path).observations.preparations, [UNCERTAIN])
        self.spawn.assert_not_called()

    def test_suspend_during_sampling(self):
        def suspend(_):
            (self.path / "SUSPEND").touch()
            return self.reading
        self.collect.side_effect = suspend
        self.assertEqual(self.new(), "resource_invalid")
        self.assertEqual(load(self.path).validation["terminal_status"], "resource_invalid")
        self.collect.assert_called_once()
        self.spawn.assert_not_called()

    def test_seal_publication_failure_remains_nonadmitting(self):
        original = Campaign.seal
        def broken(instance, name):
            if name.startswith("p"):
                raise OSError("simulated publication failure")
            return original(instance, name)
        with patch.object(Campaign, "seal", broken), self.assertRaises(OSError):
            self.new()
        with self.assertRaises(OSError):
            self.resume()
        self.spawn.assert_not_called()
        self.assertEqual(self.collect.call_count, 25)

    def test_resume_gets_new_gate_without_replacing_baseline(self):
        def cancel(*_):
            if self.images.call_count == 2:
                signal.raise_signal(signal.SIGTERM)
        self.images.side_effect = cancel
        self.assertEqual(self.new(), "interrupted")
        first = (self.path / "seals/p0001.json").read_bytes()
        temperature(self.reading, 60000)
        temperature(self.guard, 60000)
        self.assertEqual(self.resume(), "execution_failure")
        self.assertEqual(self.collect.call_count, 50)
        self.assertEqual(self.streams.call_count, 2)
        self.spawn.assert_called_once()
        snapshot = load(self.path)
        self.assertEqual(snapshot.observations.baseline_temp, 50000)
        self.assertEqual(snapshot.observations.preparations, [PASS, PASS])
        self.assertFalse(evaluate(snapshot)["eligible_for_primary_approval"])
        self.assertEqual((self.path / "seals/p0001.json").read_bytes(), first)

    def test_completed_resume_skips_preparation(self):
        from _preparation import prepare
        from _synthetic import attempt
        from test_qualification import stable_report
        host, telemetry = environment()
        static, reading = split_host(host)
        bundle = binding(document(self.args.build_evidence), POLICY, document(self.args.authorization))
        pilot = Campaign.initialize(self.root, self.config, self.plan, self.prov, static, qualification=bundle)
        boundary = campaign.boundary({}, self.prov)
        pilot.session_start(1, boundary)
        launch = prepare(pilot, 1, reading)
        for row in self.plan["runs"]:
            attempt(pilot, self.config, row, counts=100, change_report=stable_report, samples=telemetry,
                    elapsed_ms=20001, launch=launch)
            launch = None
        pilot.session_end(1, "valid", None, boundary)
        with patch("supervisor.validation.workload_fingerprints", side_effect=fingerprints):
            self.assertEqual(self.resume(), "valid")
        self.collect.assert_not_called()
        self.streams.assert_not_called()
        self.spawn.assert_not_called()
