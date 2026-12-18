from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from _support import EXPERIMENT
from supervisor.campaign import timed_gate
from supervisor.cli import main
from supervisor.configuration import Invalid, default_config, read_json, strict_json, validate
from supervisor.schedule import generate


class ConfigurationTests(unittest.TestCase):
    def test_repository_configurations_match_frozen_modes(self):
        for mode in ("pilot", "primary"):
            with self.subTest(mode=mode):
                self.assertEqual(validate(read_json(EXPERIMENT / "config" / f"{mode}.json")),
                                 default_config(mode))

    def test_missing_and_unknown_fields(self):
        for name in default_config("primary"):
            with self.subTest(name=name):
                config = default_config("primary")
                del config[name]
                with self.assertRaises(Invalid):
                    validate(config)
        with self.assertRaises(Invalid):
            validate(default_config("primary") | {"extra": 1})

    def test_wrong_scalar_and_nested_types(self):
        for key, value in (("server_workers", True), ("driver_workers", "4"),
                           ("schedule_seed", -1), ("block_seeds", [True] * 5),
                           ("block_seeds", [200201, 200201, 200203, 200204, 200205]),
                           ("block_seeds", 200201), ("campaign_mode", ["pilot"]),
                           ("warmup_seconds", 0), ("measurement_seconds", 301),
                           ("cooldown_seconds", -1), ("schema", "exp002-config-v2")):
            with self.subTest(key=key, value=value), self.assertRaises(Invalid):
                validate(default_config("primary") | {key: value})

    def test_resource_thresholds(self):
        for key, value in (("disk_floor_bytes", 1), ("disk_floor_bytes", 2**64),
                           ("preferred_primary_free_bytes", 0), ("planning_evidence_bytes", False),
                           ("minimum_available_memory_bytes", 0), ("sample_interval_seconds", True),
                           ("sample_interval_seconds", 11), ("unknown", 1)):
            with self.subTest(key=key, value=value), self.assertRaises(Invalid):
                config = default_config("primary")
                config["resources"][key] = value
                validate(config)

    def test_strict_json_envelope_and_numeric_forms(self):
        for raw in (b'{"x":1,"x":2}', b'{"a":{"x":1,"x":2}}', b'{"x":NaN}',
                    b'{"x":Infinity}', b'{"x":-Infinity}', b'{"x":1e999}', b'{"x":1.0}',
                    b'{"x":"\xff"}', b'{}{}', b'{"x":123456789012345678901}'):
            with self.subTest(raw=raw), self.assertRaises(Invalid):
                strict_json(raw)

    def test_no_default_execution_and_validate_only_has_no_subprocess(self):
        with patch("sys.stderr"), patch("sys.stdout"), patch("subprocess.Popen") as spawn:
            with self.assertRaises(SystemExit) as error:
                main([])
            self.assertEqual(error.exception.code, 2)
            self.assertEqual(main(["validate", "--config", str(EXPERIMENT / "config" / "primary.json")]), 0)
            spawn.assert_not_called()

    def test_timed_authorization_fails_closed(self):
        config = default_config("primary")
        schedule = generate(config)
        for authorization, build, qualification, pattern in (
            (None, None, None, "explicit matching"),
            ("pilot", None, None, "explicit matching"),
            ("primary", None, None, "qualified build"),
            ("primary", Path("build.json"), None, "pilot qualification"),
        ):
            with self.subTest(pattern=pattern), patch("supervisor.campaign.capture") as capture:
                with self.assertRaisesRegex(Invalid, pattern):
                    timed_gate("primary", authorization, config, schedule, None, None, build, qualification)
                capture.assert_not_called()

    def test_export_exclusive(self):
        with tempfile.TemporaryDirectory() as root, patch("sys.stdout"), patch("sys.stderr"):
            path = Path(root) / "schedule.json"
            args = ["export", "--config", str(EXPERIMENT / "config" / "pilot.json"),
                    "--output", str(path)]
            self.assertEqual(main(args), 0)
            original = path.read_bytes()
            self.assertEqual(main(args), 2)
            self.assertEqual(path.read_bytes(), original)
