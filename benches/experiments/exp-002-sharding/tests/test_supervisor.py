import os
from pathlib import Path
import selectors
import signal
import socket
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from _support import smoke_plan, startup_log
from supervisor.lifecycle import AttemptError, Capture, Deadlines, Stop, execute, readiness, worker_count
from supervisor.provenance import executable
from supervisor.validation import REPORT_LIMIT

FIXTURE = Path(__file__).with_name("fixture_child.py").resolve()


class LifecycleTests(unittest.TestCase):
    def setUp(self):
        self.config, self.schedule = smoke_plan()
        self.run = self.schedule["runs"][0]
        self.python = executable(sys.executable)

    def fixture(self, server="normal", driver="normal", extra_env=None, interrupt=False,
                limits=Deadlines(2, 2, .3, .4, 5)):
        spawn = Capture.spawn

        def fixture_spawn(capture, role, args, env):
            scenario = server if role == "server" else driver
            child = spawn(capture, role, [args[0], "-B", str(FIXTURE), role, scenario, *args[1:]],
                          env | (extra_env or {}))
            if role == "driver" and interrupt:
                os.kill(os.getpid(), signal.SIGTERM)
            return child

        with tempfile.TemporaryDirectory() as root, patch.object(Capture, "spawn", fixture_spawn):
            path = Path(root)
            with patch("supervisor.lifecycle.worker_count", return_value=16), Stop() as stop:
                result = execute(path, self.run, self.config, {"server": self.python, "driver": self.python},
                                 {"evidence": path}, path / "SUSPEND", stop, deadlines=limits)
            sizes = {child.name: child.stat().st_size for child in path.iterdir()}
        return result, sizes

    def test_parser_requires_one_complete_matching_event(self):
        raw = startup_log(41253, 16)
        self.assertEqual(readiness(raw, 16), "127.0.0.1:41253")
        self.assertEqual(readiness(raw.replace(b"INFO", b"\x1b[32mINFO\x1b[0m"), 16), "127.0.0.1:41253")
        self.assertIsNone(readiness(raw[:-1], 16))
        for bad in (raw * 2, raw[:-1], raw.replace(b":41253", b":0"),
                    raw.replace(b"storage_shards=16", b"storage_shards=16 storage_shards=4"),
                    raw.replace(b"bound address=127.0.0.1:41253", b"bound address=127.0.0.1:41254"),
                    raw.replace(b"127.0.0.1", b"192.0.2.1")):
            with self.subTest(log=bad[:70]), self.assertRaises(AttemptError):
                readiness(bad, 16, final=True)

    def test_fresh_probe_driver_and_graceful_reaping(self):
        result, sizes = self.fixture()
        self.assertEqual(result["status"], "valid", result)
        self.assertEqual(result["effective_shards"], 1)
        self.assertEqual(result["report_summary"]["workload_fingerprint"], "d74055293b888f79")
        self.assertFalse(result["report_summary"]["measurement_present"])
        self.assertGreater(sizes["driver.stderr"], 16384)
        for named, process in result["processes"].items():
            self.assertTrue(process["reaped"])
            self.assertFalse(process["forced"])
            self.assertEqual(process["terminated"], named == "server")
            self.assertEqual(process["returncode"], 0)

    def test_observes_accepted_tokio_worker_names_in_procfs(self):
        with tempfile.TemporaryDirectory() as root:
            proc = Path(root)
            for task, name in ((123, "ferrite-kv"), (124, "tokio-rt-worker"), (125, "tokio-rt-worker")):
                directory = proc / "123" / "task" / str(task)
                directory.mkdir(parents=True)
                (directory / "comm").write_text(name + "\n", encoding="ascii")
            self.assertEqual(worker_count(SimpleNamespace(pid=123), proc), 2)

    def test_wrong_effective_shards_stops_before_driver(self):
        result, _ = self.fixture(server="wrong-shards")
        self.assertEqual(result["status"], "provenance_mismatch")
        self.assertNotIn("driver", result["processes"])
        self.assertTrue(result["processes"]["server"]["reaped"])

    def test_early_server_exit_is_reaped(self):
        result, _ = self.fixture(server="early")
        self.assertEqual(result["status"], "execution_failure")
        self.assertEqual(result["processes"]["server"]["returncode"], 7)
        self.assertNotIn("driver", result["processes"])

    def test_startup_timeout_is_bounded(self):
        result, _ = self.fixture(server="silent", limits=Deadlines(.5, 1, .3, .4, 3))
        self.assertEqual(result["status"], "timeout", result)
        self.assertTrue(result["processes"]["server"]["reaped"])
        self.assertNotIn("driver", result["processes"])

    def test_stalled_driver_uses_absolute_deadline(self):
        result, _ = self.fixture(driver="stall", limits=Deadlines(2, 2, .3, .4, 2))
        self.assertEqual(result["status"], "timeout", result)
        self.assertTrue(result["processes"]["driver"]["reaped"])
        self.assertTrue(result["processes"]["server"]["reaped"])

    def test_excess_driver_output_is_bounded_and_rejected(self):
        result, sizes = self.fixture(driver="large")
        self.assertEqual(result["status"], "invalid_driver_report", result)
        self.assertTrue(result["output_truncated"]["driver.stdout"])
        self.assertEqual(sizes["driver.stdout"], REPORT_LIMIT)
        self.assertIsNone(result["report_summary"])

    def test_malformed_driver_report_is_invalid(self):
        result, _ = self.fixture(driver="bad")
        self.assertEqual(result["status"], "invalid_driver_report")
        self.assertIsNone(result["report_summary"])

    def test_nonzero_driver_without_report_is_execution_failure(self):
        result, sizes = self.fixture(driver="exit")
        self.assertEqual(result["status"], "execution_failure")
        self.assertEqual(result["processes"]["driver"]["returncode"], 7)
        self.assertGreater(sizes["driver.stderr"], 0)

    def test_forced_server_cleanup_invalidates_valid_driver(self):
        result, _ = self.fixture(server="forced")
        self.assertEqual(result["status"], "cleanup_failure", result)
        self.assertEqual(result["prior_result"]["status"], "valid")
        self.assertEqual(result["processes"]["server"]["returncode"], -signal.SIGKILL)
        self.assertTrue(result["processes"]["server"]["reaped"])
        self.assertIsNone(result["report_summary"])

    def test_interruption_reaps_only_owned_processes(self):
        unrelated = subprocess.Popen([sys.executable, "-B", "-c", "import signal; signal.pause()"])
        try:
            result, _ = self.fixture(driver="stall", interrupt=True)
            self.assertEqual(result["status"], "interrupted")
            self.assertTrue(all(p["reaped"] for p in result["processes"].values()))
            self.assertIsNone(unrelated.poll())
        finally:
            unrelated.terminate()
            unrelated.wait(timeout=2)

    def test_announced_unrelated_endpoint_is_never_probed(self):
        with socket.socket() as unrelated, selectors.DefaultSelector() as selector:
            unrelated.bind(("127.0.0.1", 0))
            unrelated.listen()
            selector.register(unrelated, selectors.EVENT_READ)
            result, _ = self.fixture(server="foreign",
                                     extra_env={"FIXTURE_PORT": str(unrelated.getsockname()[1])})
            self.assertEqual(result["status"], "execution_failure")
            self.assertIn("does not belong", result["reason"])
            self.assertNotIn("driver", result["processes"])
            self.assertEqual(selector.select(0), [])

    def test_nonempty_readiness_database_is_correctness_failure(self):
        result, _ = self.fixture(server="nonempty")
        self.assertEqual(result["status"], "correctness_failure", result)
        self.assertNotIn("driver", result["processes"])
