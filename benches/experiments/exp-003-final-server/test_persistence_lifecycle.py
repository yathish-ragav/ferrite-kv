"""Regression tests for persistence benchmark lifecycle helpers."""

import tempfile
import unittest
from pathlib import Path

from persistence_lifecycle import persistence_env, check_aof
from persistence_workload import budget


class PersistenceLifecycleTests(unittest.TestCase):

    def test_disabled_removes_inherited_settings(self):
        env = persistence_env(
            {
                "PATH": "/usr/bin",
                "FERRITE_AOF_MODE": "reopen",
                "FERRITE_AOF_POLICY": "always",
                "FERRITE_AOF_DIR": "/unused",
            },
            "disabled",
            None,
        )
        self.assertEqual(env, {"PATH": "/usr/bin"})

    def test_invalid_policy_rejected(self):
        with self.assertRaises((ValueError, RuntimeError)):
            persistence_env({}, "invalid", None)

    def test_initialize_private_directory(self):
        for policy in ("never", "everysec", "always"):
            with self.subTest(policy=policy):
                with tempfile.TemporaryDirectory() as temp:
                    root = Path(temp)
                    env = persistence_env({}, policy, root)

                    self.assertEqual(
                        env["FERRITE_AOF_MODE"], "initialize"
                    )
                    self.assertEqual(
                        env["FERRITE_AOF_POLICY"], policy
                    )
                    self.assertEqual(
                        Path(env["FERRITE_AOF_DIR"]),
                        root.resolve(),
                    )

    def test_nonempty_directory_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "unexpected").touch()

            with self.assertRaises((ValueError, RuntimeError)):
                persistence_env({}, "always", root)

    def test_nonprivate_directory_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            root.chmod(0o755)

            with self.assertRaises((ValueError, RuntimeError)):
                persistence_env({}, "always", root)

    def test_missing_recovery_files_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises((ValueError, RuntimeError)):
                persistence_env(
                    {}, "always", Path(temp), reopen=True
                )

    def test_reopen_existing_pair(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "data.aof").touch()
            (root / "data.meta").touch()

            env = persistence_env(
                {}, "everysec", root, reopen=True
            )

            self.assertEqual(env["FERRITE_AOF_MODE"], "reopen")
            self.assertEqual(env["FERRITE_AOF_POLICY"], "everysec")

    def test_aof_budget_enforced(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = root / "data.aof"

            with path.open("wb") as handle:
                handle.truncate(budget(0))

            self.assertEqual(check_aof(root, 0), budget(0))

            with path.open("wb") as handle:
                handle.truncate(budget(0) + 1)

            with self.assertRaises((ValueError, RuntimeError)):
                check_aof(root, 0)

    def test_aof_symlink_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            target = root / "target"

            with target.open("wb") as handle:
                handle.truncate(budget(0))

            (root / "data.aof").symlink_to(target)

            with self.assertRaises((ValueError, RuntimeError)):
                check_aof(root, 0)


if __name__ == "__main__":
    unittest.main()
