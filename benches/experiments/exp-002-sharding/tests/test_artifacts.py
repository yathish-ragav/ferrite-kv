from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from _support import ENDPOINT, report, smoke_plan, startup_log
from supervisor import RESULTS_SCHEMA
from supervisor.artifacts import Campaign, append, publish, records
from supervisor.campaign import REPO, resume, utc
from supervisor.configuration import Invalid, canonical
from supervisor.lifecycle import STREAMS
from supervisor.provenance import capture, runtime_settings, sha256
from supervisor.validation import invocation

SERVER = Path(sys.executable)
DRIVER = Path("/bin/true")


def fixture_outcome(path, row, config, status="valid"):
    configuration = invocation(row, config, ENDPOINT)
    result = report(configuration)
    summary = {key: result[key] for key in ("correctness", "warmup", "cohort")}
    summary.update(workload_fingerprint=result["workload"]["fingerprint"], measurement_present=False)
    processes = {role: {"pid": i, "terminated": role == "server", "forced": False,
                        "reaped": True, "returncode": 0}
                 for i, role in enumerate(("server", "driver"), 100)}
    for stream in STREAMS:
        value = {"server.stdout": startup_log(41253, row["shards"]) + b"FerriteKV shutdown complete\n",
                 "driver.stdout": canonical(result)}.get(stream, b"")
        publish(path / stream, value)
    publish(path / "resources.jsonl", canonical({"elapsed_ms": 0}) + canonical({"elapsed_ms": 1}))
    return {"status": status, "reason": None if status == "valid" else "controlled outcome",
            "prior_result": None, "elapsed_ms": 1, "endpoint": ENDPOINT, "effective_shards": row["shards"],
            "observed_server_tokio_workers": 16, "driver_configuration": configuration,
            "server_runtime_environment": runtime_settings(row["shards"], 16),
            "processes": processes, "report_summary": summary if status == "valid" else None,
            "resource_samples": 2, "output_truncated": dict.fromkeys(STREAMS, False)}


def simulate_execution(path, row, config, *_args, **_kwargs):
    return fixture_outcome(path, row, config)


class ArtifactTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.config, self.schedule = smoke_plan()
        self.provenance = capture(REPO, SERVER, DRIVER, self.config, self.schedule)
        self.campaign = Campaign.initialize(self.root, self.config, self.schedule, self.provenance, {})

    def history(self):
        return self.campaign.replay(self.schedule, self.config)

    def attempt(self, row_number, number=1, generation=1, status="valid"):
        row = self.schedule["runs"][row_number]
        attempt = {"logical_run_id": row["logical_run_id"], "attempt_id": f"a{number:04d}",
                   "generation": generation, "group_id": row["group_id"]}
        path = self.campaign.start(attempt, row, utc())
        outcome = fixture_outcome(path, row, self.config, status)
        self.campaign.finish(attempt, outcome | {"attempt": attempt, "schema": RESULTS_SCHEMA,
                                                "ended_utc": utc(), "executable_identity_rechecked": True,
                                                "performance_eligible": False})
        return attempt, path

    def test_exclusive_campaign_and_atomic_metadata_publication(self):
        other = Campaign.initialize(self.root, self.config, self.schedule, self.provenance, {})
        self.assertNotEqual(self.campaign.path, other.path)
        fixed = self.campaign.path / "manifest.json"
        original = fixed.read_bytes()
        with self.assertRaises(FileExistsError):
            publish(fixed, b"replacement")
        self.assertEqual(fixed.read_bytes(), original)
        self.assertFalse(list(self.campaign.path.glob(".publish-*")))
        with self.campaign.lock():
            with self.assertRaises(BlockingIOError), Campaign(self.campaign.path).lock():
                self.fail("concurrent writer obtained lock")

    def test_append_only_attempts_and_valid_resume_skips_completed(self):
        self.campaign.session_start(1, {})
        prefix = self.campaign.events.read_bytes()
        _, first = self.attempt(0)
        self.attempt(1)
        self.campaign.session_end(1, "valid", None, {})
        events = list(records(self.campaign.events))
        self.assertTrue(self.campaign.events.read_bytes().startswith(prefix))
        self.assertEqual([event["kind"] for event in events],
                         ["session_start", "attempt_start", "attempt_end", "attempt_start",
                          "attempt_end", "session_end"])
        self.assertEqual(self.history().session, 1)
        before = self.campaign.events.read_bytes(), self.campaign.runs.read_bytes(), sha256(first / "SHA256SUMS")
        with patch("supervisor.campaign.execute") as execute:
            self.assertEqual(resume(self.campaign.path), "valid")
            execute.assert_not_called()
        self.assertEqual(before, (self.campaign.events.read_bytes(), self.campaign.runs.read_bytes(),
                                  sha256(first / "SHA256SUMS")))

    def test_duplicate_attempt_cannot_overwrite(self):
        self.campaign.session_start(1, {})
        attempt, path = self.attempt(0)
        original = (path / "metadata.json").read_bytes()
        with self.assertRaises(FileExistsError):
            self.campaign.start(attempt, self.schedule["runs"][0], utc())
        self.assertEqual((path / "metadata.json").read_bytes(), original)

    def test_incomplete_attempt_requires_operator(self):
        row = self.schedule["runs"][0]
        history = self.history()
        self.campaign.session_start(1, {})
        self.campaign.start(history.attempt(row), row, utc())
        with patch("supervisor.campaign.execute") as execute:
            with self.assertRaisesRegex(Invalid, "operator"):
                resume(self.campaign.path)
            execute.assert_not_called()

    def test_incomplete_terminal_record_is_detected(self):
        with self.campaign.events.open("ab") as stream:
            stream.write(b'{"sequence":')
        with self.assertRaisesRegex(Invalid, "incomplete"):
            self.history()

    def test_corruption_is_detected(self):
        self.campaign.session_start(1, {})
        _, path = self.attempt(0)
        self.campaign.session_end(1, "interrupted", "controlled stop", {})
        self.assertEqual(self.history().final_status, "interrupted")
        with (path / "driver.stderr").open("ab") as stream:
            stream.write(b"corruption")
        with self.assertRaisesRegex(Invalid, "checksum mismatch"):
            self.history()

    def test_duplicate_run_record_is_detected(self):
        self.campaign.session_start(1, {})
        self.attempt(0)
        self.campaign.session_end(1, "interrupted", "controlled stop", {})
        entry = list(records(self.campaign.runs))[0]
        append(self.campaign.runs, entry)
        with self.assertRaisesRegex(Invalid, "duplicate"):
            self.history()

    def test_missing_seal_is_not_silently_recreated(self):
        self.campaign.session_start(1, {})
        self.campaign.session_end(1, "interrupted", "controlled stop", {})
        (self.campaign.seals / "s0001.json").unlink()
        with self.assertRaises(FileNotFoundError):
            self.history()

    def test_interrupted_attempt_retries_only_its_logical_run(self):
        self.campaign.session_start(1, {})
        first, _ = self.attempt(0)
        second, _ = self.attempt(1, status="interrupted")
        self.campaign.session_end(1, "interrupted", "controlled stop", {})
        with patch("supervisor.campaign.execute", side_effect=simulate_execution) as execute:
            self.assertEqual(resume(self.campaign.path), "valid")
            self.assertEqual(execute.call_count, 1)
        entries = list(records(self.campaign.runs))
        self.assertEqual(entries[0]["attempt"], first)
        self.assertEqual(entries[1]["attempt"], second | {"attempt_id": "a0002"})
        self.assertEqual(self.history().session, 2)

    def test_environmental_replacement_keeps_old_group_evidence(self):
        self.campaign.session_start(1, {})
        first, old = self.attempt(0)
        self.attempt(1, status="resource_invalid")
        self.campaign.session_end(1, "resource_invalid", "controlled floor", {})
        preserved = sha256(old / "SHA256SUMS")
        with patch("supervisor.campaign.execute", side_effect=simulate_execution) as execute:
            with self.assertRaisesRegex(Invalid, "entire matched group"):
                resume(self.campaign.path)
            self.assertEqual(resume(self.campaign.path, replace_group=first["group_id"],
                                    reason="floor restored"), "valid")
            self.assertEqual(execute.call_count, 2)
        journal = list(records(self.campaign.runs))
        self.assertEqual([entry["attempt"]["generation"] for entry in journal], [1, 2, 2])
        self.assertEqual([entry["attempt"]["attempt_id"] for entry in journal], ["a0001", "a0002", "a0002"])
        self.assertEqual(self.history().generation, {first["group_id"]: 2})
        self.assertEqual(sha256(old / "SHA256SUMS"), preserved)

    def test_correctness_and_provenance_failures_block_resume(self):
        for status in ("correctness_failure", "provenance_mismatch", "invalid_driver_report"):
            with self.subTest(status=status):
                self.campaign = Campaign.initialize(self.root, self.config, self.schedule, self.provenance, {})
                self.campaign.session_start(1, {})
                self.attempt(0, status=status)
                self.campaign.session_end(1, status, "controlled rejection", {})
                with self.assertRaisesRegex(Invalid, "investigation"):
                    resume(self.campaign.path)
