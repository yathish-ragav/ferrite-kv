from contextlib import closing
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from _support import smoke_plan
from supervisor import resources
from supervisor.configuration import GIB
from supervisor.resources import (UNAVAILABLE, ResourceInvalid, host, kib_fields, require_resources)


class ResourceTests(unittest.TestCase):
    def test_linux_unavailable_marker_and_memory_units(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "meminfo"
            self.assertEqual(kib_fields(path, ("MemAvailable",)), {"MemAvailable": UNAVAILABLE})
            path.write_text("MemAvailable: 1024 kB\nSwapTotal: 0 kB\n", encoding="ascii")
            self.assertEqual(kib_fields(path, ("MemAvailable", "SwapTotal")),
                             {"MemAvailable": 1048576, "SwapTotal": 0})

    def test_hard_floor_and_operator_suspend(self):
        config, _ = smoke_plan()
        policy = config["resources"]
        with tempfile.TemporaryDirectory() as root:
            marker = Path(root) / "SUSPEND"
            observation = {"disks": {"output": {"available_bytes": 9 * GIB}},
                           "memory": {"available_bytes": UNAVAILABLE}}
            require_resources(observation, policy, marker)
            with self.assertRaisesRegex(ResourceInvalid, "available memory"):
                require_resources(observation, policy | {"minimum_available_memory_bytes": 1}, marker)
            observation["disks"]["output"]["available_bytes"] = 3 * GIB - 1
            with self.assertRaisesRegex(ResourceInvalid, "disk"):
                require_resources(observation, policy, marker)
            marker.touch()
            with self.assertRaisesRegex(ResourceInvalid, "operator"):
                require_resources(observation, policy, marker)

    def test_capture_requested_host_metadata(self):
        with tempfile.TemporaryDirectory() as root:
            result = host({"output": Path(root)}, 16, [4, 8])
            self.assertEqual(result["server_workers_requested"], 16)
            self.assertEqual(result["driver_workers_scheduled"], [4, 8])
            self.assertGreater(result["disks"]["output"]["capacity_bytes"], 0)
            self.assertIn("available_bytes", result["memory"])
            for field in ("affinity_cpu_ids", "frequency_policy", "cgroups", "load_1_5_15_minutes",
                          "power_supply", "thermal", "limits", "physical_topology"):
                self.assertIn(field, result)


class CounterDiscoveryTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.base = self.root / "devices/system/cpu"
        self.base.mkdir(parents=True)
        sysfs = patch.object(resources, "SYS", self.root)
        sysfs.start()
        self.addCleanup(sysfs.stop)

    def counter(self, cpu, kind):
        path = self.base / f"cpu{cpu}/thermal_throttle/{kind}_throttle_count"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("7")
        return str(path)

    def test_core_and_package_capacity_and_sorted_selection(self):
        limit = resources.MAX_SENSOR_FILES
        self.assertEqual(limit, 64)
        self.assertEqual(resources.throttle_counters(), (UNAVAILABLE, "complete"))
        for kind in ("core", "package"):
            paths = []
            for i in reversed(range(limit + 20)):
                paths.append(self.counter(i, kind))
                if len(paths) in (1, limit, limit + 1, limit + 20):
                    with self.subTest(kind=kind, count=len(paths)), patch.object(
                            resources, "text", wraps=resources.text) as read:
                        counts, state = resources.throttle_counters()
                        self.assertEqual(list(counts), sorted(paths)[:limit])
                        self.assertEqual(read.call_count, min(len(paths), limit))
                        self.assertEqual(state, "complete" if len(paths) <= limit else "truncated")
            for path in paths:
                Path(path).unlink()

    def test_core_and_package_share_the_read_limit(self):
        for cpu in range(32):
            self.counter(cpu, "package")
            self.counter(cpu, "core")
        self.assertEqual(resources.throttle_counters()[1], "complete")
        self.counter(32, "core")
        counts, state = resources.throttle_counters()
        self.assertEqual((len(counts), state), (64, "truncated"))

    def test_directory_scan_budget_marks_unknown(self):
        self.counter(0, "core")
        for index in range(4):
            (self.base / f"other{index}").touch()
        with patch.object(resources, "MAX_CPUS", 3):
            self.assertEqual(resources.throttle_counters()[1], "unknown")

    def test_partial_enumeration_keeps_readable_entries(self):
        path = self.counter(0, "core")
        scandir = resources.os.scandir

        def broken(directory):
            with scandir(directory) as entries:
                yield next(entries)
                raise PermissionError

        with patch.object(resources.os, "scandir", side_effect=lambda directory: closing(broken(directory))):
            self.assertEqual(resources.throttle_counters(), ({path: "7"}, "unknown"))
        with patch.object(resources.os, "scandir", side_effect=PermissionError):
            self.assertEqual(resources.throttle_counters(), (UNAVAILABLE, "unknown"))
