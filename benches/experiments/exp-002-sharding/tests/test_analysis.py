"""Independent numerical checks and integrated sealed-campaign acceptance."""

import csv
from fractions import Fraction
import hashlib
from io import StringIO
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET

from _synthetic import attempt, complete, fingerprints, setup
import analyze
from analysis import SYNTHETIC_LABEL
from analysis.evidence import load
from analysis.figures import figure, number
from analysis.hypotheses import row as hypothesis
from analysis.outputs import publish
from analysis.statistics import describe, ratio
from supervisor.artifacts import FROZEN, append, checksums, records
from supervisor.campaign import resume
from supervisor.configuration import Invalid, canonical, identity
from supervisor.validation import client_fingerprint


def hashes(path):
    return {item.relative_to(path).as_posix(): hashlib.sha256(item.read_bytes()).hexdigest()
            for item in path.rglob("*") if item.is_file()}


def open_csv(path):
    with path.open(encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


class CalculationTests(unittest.TestCase):
    def test_odd_even_median_and_interpolation(self):
        self.assertEqual(describe([9, 1, 4])["median"], 4)
        self.assertEqual(describe([20, 0, 10, 30]),
                         {"n": 4, "median": 15, "min": 0, "max": 30,
                          "q1": Fraction(15, 2), "q3": Fraction(45, 2), "iqr": 15, "mad": 10})

    def test_constant_and_outlier_preserved(self):
        self.assertEqual(describe([1] * 5)["iqr"], 0)
        self.assertEqual(describe([1] * 5)["mad"], 0)
        self.assertEqual(describe([1, 2, 3, 4, 100_000])["max"], 100_000)

    def test_zero_denominator_rejected(self):
        with self.assertRaisesRegex(Invalid, "nonpositive"):
            ratio(1, 0)

    def test_ties_and_unanimous_contrary(self):
        blocks = ["b01", "b02", "b03", "b04", "b05"]
        mixed = hypothesis("H1", "factors", "ratio", 1, 1, blocks, [2, 3, 1, 0, 4])
        self.assertEqual((mixed["agree"], mixed["contrary"], mixed["ties"]), (3, 1, 1))
        self.assertEqual(mixed["assessment"], "mixed or inconclusive")
        contrary = hypothesis("H1", "factors", "ratio", 1, 1, blocks, [0] * 5)
        self.assertEqual(contrary["assessment"], "directionally contrary")

    def test_format_is_fixed_half_even_without_negative_zero(self):
        self.assertEqual(number(Fraction(3001, 2000)), "1.500")
        self.assertEqual(number(Fraction(3003, 2000)), "1.502")
        self.assertEqual(number(Fraction(-1, 2000000000), 9), "0.000000000")

    def test_svg_handles_missing_and_constant_zero_points_and_escapes_text(self):
        svg = figure("<&>", "ops/s", "shard", (1,), [("<&>", [("uniform", {1: (0, 0, 0)})]),
                     ("missing", [("uniform", {})])], True)
        root = ET.fromstring(svg)
        self.assertIn("<&>", "".join(root.itertext()))
        self.assertIn(SYNTHETIC_LABEL, "".join(root.itertext()))

    def test_independent_rust_fingerprints_match_python_golden_inputs(self):
        for seed, client, mix, distribution, expected in (
                (200200, 0, "95/5", "uniform", "24d05d0a51330011"),
                (200200, 1, "50/50", "hot", "d2f7dbd3c68e1f8d")):
            with self.subTest(seed=seed, mix=mix):
                config = {"seed": seed, "mix": mix, "distribution": distribution, "clients": client + 1}
                self.assertEqual(fingerprints(config, 163840)[client], expected)
                self.assertEqual(client_fingerprint(seed, client, mix, distribution, 163840), expected)


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.campaign, self.config, self.schedule, self.boundary = setup(self.root)
        self.campaign.session_start(1, self.boundary)
        provider = patch("supervisor.validation.workload_fingerprints", side_effect=fingerprints)
        provider.start()
        self.addCleanup(provider.stop)

    def first(self, **kwargs):
        return attempt(self.campaign, self.config, self.schedule["runs"][0], **kwargs)

    def end(self, status="interrupted", boundary=None):
        self.campaign.session_end(1, status, "test" if status != "valid" else None,
                                  self.boundary if boundary is None else boundary)

    def test_rejects_driver_checksum_corruption(self):
        location = self.first()
        self.end()
        (location / "driver.stderr").write_bytes(b"changed")
        with self.assertRaisesRegex(Invalid, "checksum mismatch"):
            load(self.campaign.path)

    def test_rejects_missing_seal(self):
        self.end()
        (self.campaign.seals / "s0001.json").unlink()
        with self.assertRaises(FileNotFoundError):
            load(self.campaign.path)

    def test_unfinished_attempt_fails_closed(self):
        row = self.schedule["runs"][0]
        self.campaign.start({"group_id": row["group_id"], "logical_run_id": row["logical_run_id"],
                             "attempt_id": "a0001", "generation": 1}, row, self.boundary["utc"])
        with self.assertRaisesRegex(Invalid, "incomplete/unknown"):
            load(self.campaign.path)

    def test_sealed_missing_runs_stay_diagnostic(self):
        self.first()
        self.end()
        snapshot = load(self.campaign.path)
        self.assertFalse(snapshot.validation["complete"])
        self.assertEqual(len(snapshot.validation["missing_logical_runs"]), 299)
        self.assertEqual(snapshot.runs, [])
        with self.assertRaisesRegex(Invalid, "unavailable"):
            publish(snapshot, self.campaign.path, self.root / "invalid", "primary")

    def test_falsely_complete_session_rejects_missing_runs(self):
        self.first()
        self.end("valid")
        with self.assertRaisesRegex(Invalid, "missing"):
            load(self.campaign.path)

    def test_duplicate_accepted_journal_entry_rejected(self):
        self.first()
        self.end()
        first = next(records(self.campaign.runs))
        append(self.campaign.runs, first)
        with self.assertRaisesRegex(Invalid, "duplicate"):
            load(self.campaign.path)

    def test_group_mixing_rejected_even_with_correct_checksums(self):
        self.first()
        attempt(self.campaign, self.config, self.schedule["runs"][1], generation=2)
        self.end()
        with self.assertRaisesRegex(Invalid, "scheduled attempt identity"):
            load(self.campaign.path)

    def test_wrong_provenance_configuration_hash(self):
        self.end()
        self.rewrite("manifest.json", lambda manifest: manifest["provenance"].update(
            configuration_sha256="f" * 64))
        with self.assertRaisesRegex(Invalid, "configuration SHA-256"):
            load(self.campaign.path)

    def test_wrong_schedule_hash(self):
        self.end()
        self.rewrite("manifest.json", lambda manifest: manifest["provenance"].update(schedule_sha256="f" * 64))
        with self.assertRaisesRegex(Invalid, "schedule SHA-256"):
            load(self.campaign.path)

    def test_balanced_but_wrong_order_rejected_with_updated_manifest_hash(self):
        self.end()
        def reshuffle(schedule):
            schedule["runs"][:8] = schedule["runs"][4:8] + schedule["runs"][:4]
        new = self.rewrite("schedule.json", reshuffle)
        self.rewrite("manifest.json", lambda manifest: manifest["provenance"].update(schedule_sha256=identity(new)))
        with self.assertRaisesRegex(Invalid, "deterministic frozen schedule"):
            load(self.campaign.path)

    def test_seed_from_wrong_block_is_rejected(self):
        self.end()
        self.rewrite("schedule.json", lambda schedule: schedule["runs"][0].update(seed=200205))
        with self.assertRaisesRegex(Invalid, "matched run"):
            load(self.campaign.path)

    def test_wrong_raw_driver_report_rejected_even_when_sealed(self):
        self.first(change_report=lambda report: report.update(errors=1))
        self.end()
        with self.assertRaisesRegex(Invalid, "driver errors"):
            load(self.campaign.path)

    def test_boundary_must_bind_recorded_executables(self):
        self.end(boundary=self.boundary | {"executables_sha256": "f" * 64})
        with self.assertRaisesRegex(Invalid, "boundary executables"):
            load(self.campaign.path)

    def test_lock_blocks_concurrent_writer_and_current_bytes_are_optional(self):
        self.end()
        with self.campaign.lock():
            with self.assertRaises(BlockingIOError):
                load(self.campaign.path)
        with self.campaign.lock(shared=True):
            self.assertFalse(load(self.campaign.path).validation["current_executable_identity_verified"])
        with self.assertRaisesRegex(Invalid, "executable identity unavailable"):
            load(self.campaign.path, verify_current=True)

    def test_noncooperating_mutation_during_read_is_detected(self):
        self.first()
        self.end()
        before = self.campaign.path / "SUSPEND"
        original = self.campaign.__class__.verify_admitted

        def mutate(location, outcome, row, config):
            before.write_bytes(b"operator change")
            return original(location, outcome, row, config)

        with patch.object(self.campaign.__class__, "verify_admitted", side_effect=mutate):
            with self.assertRaisesRegex(Invalid, "source campaign changed"):
                load(self.campaign.path)

    def rewrite(self, name, edit):
        path = self.campaign.path / name
        value = json.loads(path.read_bytes())
        edit(value)
        path.write_bytes(canonical(value))
        (self.campaign.path / "SHA256SUMS").write_bytes(checksums(self.campaign.path, FROZEN))
        return value


class IntegratedAnalysisTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        cls.root = Path(directory.name)
        cls.campaign = complete(cls.root)
        cls.source_hashes = hashes(cls.campaign.path)
        with patch("supervisor.validation.workload_fingerprints", side_effect=fingerprints):
            cls.snapshot = load(cls.campaign.path)
            publish(cls.snapshot, cls.campaign.path, cls.root / "first", "primary")
            publish(load(cls.campaign.path), cls.campaign.path, cls.root / "second", "primary")
        cls.output = cls.root / "first"
        cls.runs = open_csv(cls.output / "run-metrics.csv")
        cls.configurations = open_csv(cls.output / "configuration-summary.csv")

    def test_active_generations_and_cardinalities(self):
        validated = self.snapshot.validation
        self.assertEqual((validated["mode"], validated["complete"], validated["active_logical_runs"]),
                         ("primary", True, 300))
        self.assertFalse(validated["primary_performance_eligible"])
        self.assertEqual(len(self.runs), 300)
        self.assertEqual(len(self.configurations), 60)
        self.assertTrue(all(record["eligible_runs"] == "5" for record in self.configurations))
        self.assertEqual(len({record["logical_run_id"] for record in self.runs}), 300)
        self.assertEqual(len([row for row in self.runs if row["generation"] == "2"]), 4)
        audit = self.snapshot.exclusions
        self.assertEqual([row["status"] for row in audit["attempts"]], ["valid", "valid", "resource_invalid"])
        self.assertTrue(all(row["superseded"] for row in audit["attempts"]))
        self.assertEqual(audit["supersessions"][0]["reason"], "synthetic matched group replacement")

    def test_window_denominator_late_completions_and_high_latency_are_preserved(self):
        row = next(row for row in self.runs if row["seed"] == "200205" and row["clients"] == "128"
                   and row["shards"] == "64" and row["mix"] == "95/5")
        self.assertEqual(row["all_completed"], "25600")
        self.assertEqual(row["all_attempted"], "25600")
        self.assertEqual(row["all_in_window"], "25599")
        self.assertEqual(row["all_late"], "1")
        self.assertEqual(row["late_fraction"], "0.000039062")
        self.assertEqual(row["all_throughput_ops_s"], "1279.950000000")
        self.assertEqual(row["get_throughput_ops_s"], "1215.950000000")
        self.assertEqual(row["set_throughput_ops_s"], "64.000000000")
        self.assertEqual(row["all_latency_count"], "25600")
        self.assertEqual(row["all_latency_mean_ns"], "1024.000000000")
        self.assertEqual(row["all_latency_max_ns"], "1024")
        self.assertEqual(row["all_latency_p99_ns"], "1039")
        run_id = row["logical_run_id"]
        seconds = [r for r in open_csv(self.output / "per-second.csv") if r["logical_run_id"] == run_id]
        self.assertEqual((len(seconds), seconds[0]["all_completions_per_second"]), (25, "25599"))
        self.assertEqual((seconds[20]["window"], seconds[20]["all_completions_per_second"]), ("drain", "1"))
        clients = [r for r in open_csv(self.output / "client-counts.csv") if r["logical_run_id"] == run_id]
        self.assertEqual((len(clients), clients[0]["get_attempted"], clients[0]["get_late"]), (128, "190", "1"))

    def test_absent_classes_and_run_level_latency_summary(self):
        absent = next(row for row in self.runs if row["mix"] == "100/0")
        self.assertEqual(absent["set_latency_p99_ns"], "")
        self.assertEqual(absent["set_latency_mean_ns"], "")
        self.assertEqual(absent["set_latency_count"], "0")
        summary = next(row for row in self.configurations if row["clients"] == "128" and row["shards"] == "64"
                       and row["mix"] == "95/5")
        self.assertEqual(summary["all_latency_p99_ns_median"], "5.000000000")
        self.assertEqual(summary["all_latency_p99_ns_max"], "1039.000000000")

    def test_pairing_uses_median_of_ratios_and_preserves_low_observations(self):
        shard = open_csv(self.output / "shard-speedup-summary.csv")
        selected = next(row for row in shard if row["distribution"] == "uniform" and row["clients"] == "64"
                        and row["mix"] == "100/0" and row["shards"] == "16")
        self.assertEqual([selected[f"speedup_{key}"] for key in ("median", "min", "max", "iqr", "mad")],
                         ["2.000000000", "0.500000000", "4.000000000", "2.000000000", "1.000000000"])
        relevant = [row for row in self.configurations if row["distribution"] == "uniform" and
                    row["clients"] == "64" and row["mix"] == "100/0" and row["shards"] in ("1", "16")]
        self.assertEqual([row["all_throughput_ops_s_median"] for row in relevant],
                         ["512.000000000", "512.000000000"])

    def test_concurrency_scaling_uses_same_shard_block_and_only_uniform(self):
        pairs = open_csv(self.output / "concurrency-scaling.csv")
        self.assertEqual((len(pairs), {row["distribution"] for row in pairs}), (240, {"uniform"}))
        row = next(row for row in pairs if (row["block_id"], row["shards"], row["clients"], row["mix"])
                   == ("b01", "16", "64", "100/0"))
        self.assertEqual((row["speedup"], row["per_client_efficiency"]), ("128.000000000", "2.000000000"))

    def test_all_hypotheses_match_independent_block_values(self):
        results = json.loads((self.output / "hypotheses.json").read_bytes())["hypotheses"]
        expected = {
            "H1": ["2.000000000", "0.500000000", "3.000000000", "1.000000000", "4.000000000"],
            "H2": ["-1.000000000", "0.500000000", "-2.000000000", "0.000000000", "-3.000000000"],
            "H3 100/0": ["-1.000000000", "0.500000000", "-2.000000000", "0.000000000", "-3.000000000"],
            "H3 95/5": ["-1.500000000"] * 5,
            "H3 50/50": ["0.000000000"] * 5,
            "H4": ["0.500000000", "0.166666667", "0.250000000", "1.000000000", "0.500000000"],
            "H5": ["0.000000000", "-0.693147181", "-0.405465108", "0.693147181", "-0.287682072"],
        }
        self.assertEqual({item["hypothesis"]: list(item["effect_by_block"].values()) for item in results}, expected)
        self.assertEqual((results[0]["agree"], results[0]["contrary"], results[0]["ties"]), (3, 1, 1))
        self.assertEqual(results[3]["assessment"], "directionally consistent")
        self.assertEqual(results[4]["assessment"], "mixed or inconclusive")
        self.assertEqual(len(open_csv(self.output / "hypotheses.csv")), 7)

    def test_stable_outputs_exclusive_directory_and_source_immutability(self):
        self.assertEqual(hashes(self.output), hashes(self.root / "second"))
        self.assertEqual(hashes(self.campaign.path), self.source_hashes)
        with self.assertRaises(FileExistsError):
            publish(self.snapshot, self.campaign.path, self.output, "validation")
        with self.assertRaisesRegex(Invalid, "inside source campaign"):
            publish(self.snapshot, self.campaign.path, self.campaign.path / "derived", "validation")
        self.assertEqual(hashes(self.campaign.path), self.source_hashes)
        index = dict(line.split("  ", 1)[::-1] for line in (self.output / "SHA256SUMS").read_text().splitlines())
        actual = hashes(self.output)
        del actual["SHA256SUMS"]
        self.assertEqual(index, actual)
        ordering = self.snapshot.runs
        self.assertEqual([row["logical_run_id"] for row in self.runs],
                         [row["logical_run_id"] for row in ordering])

    def test_synthetic_labels_and_all_figures(self):
        self.assertEqual({row["evidence_class"] for row in self.runs}, {SYNTHETIC_LABEL})
        manifest = json.loads((self.output / "analysis-manifest.json").read_text())
        self.assertEqual(manifest["report"], "synthetic-primary-test")
        self.assertEqual(manifest["evidence_class"], SYNTHETIC_LABEL)
        paths = list((self.output / "figures").glob("*.svg"))
        self.assertEqual(len(paths), 6)
        for path in paths:
            with self.subTest(path=path.name):
                root = ET.parse(path).getroot()
                self.assertEqual(root.tag, "{http://www.w3.org/2000/svg}svg")
                self.assertIn(SYNTHETIC_LABEL, " ".join(root.itertext()))
                self.assertGreater(len(root.findall(".//{http://www.w3.org/2000/svg}circle")), 0)

    def test_public_primary_rejects_even_complete_synthetic_campaign(self):
        output = self.root / "public-primary"
        with patch("analysis.evidence.verify_executables") as current, \
                patch("supervisor.validation.workload_fingerprints", side_effect=fingerprints), \
                patch("sys.stderr", new_callable=StringIO) as err:
            status = analyze.main(["primary", "--campaign", str(self.campaign.path), "--output", str(output)])
        self.assertEqual(status, 2)
        self.assertIn("ineligible", err.getvalue())
        current.assert_not_called()
        self.assertFalse(output.exists())

    def test_timed_resume_cannot_launch_or_recapture_provenance(self):
        with patch("supervisor.validation.workload_fingerprints", side_effect=fingerprints), \
                patch("supervisor.campaign.capture") as capture, patch("supervisor.campaign.execute") as execute:
            with self.assertRaisesRegex(Invalid, "timed execution is gated"):
                resume(self.campaign.path)
        capture.assert_not_called()
        execute.assert_not_called()

    def test_pilot_in_isolation_and_primary_rejects_it(self):
        campaign = complete(self.root, "pilot")
        output = self.root / "pilot"
        with patch("supervisor.validation.workload_fingerprints", side_effect=fingerprints):
            snapshot = load(campaign.path)
            publish(snapshot, campaign.path, output, "pilot")
            with patch("sys.stderr", new_callable=StringIO) as err:
                status = analyze.main(["primary", "--campaign", str(campaign.path),
                                       "--output", str(self.root / "pilot-in-primary")])
        self.assertEqual(status, 2)
        self.assertIn("ineligible", err.getvalue())
        report = json.loads((output / "pilot-diagnostics.json").read_text())
        self.assertEqual(len(report["worker_comparisons"]), 4)
        self.assertEqual({entry["eight_minus_four"]["all_throughput_ops_s"]
                          for entry in report["worker_comparisons"]}, {"0.000000000"})
        self.assertEqual(len(open_csv(output / "run-metrics.csv")), 14)
        self.assertFalse((output / "hypotheses.json").exists())
