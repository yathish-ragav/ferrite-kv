from pathlib import Path
import tempfile
import unittest

from _support import smoke_plan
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
