"""Run and resume admission against controlled storage at the launch boundary."""

from contextlib import nullcontext
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from _support import smoke_plan
from test_artifacts import DRIVER, SERVER, fixture_outcome
from supervisor import RESULTS_SCHEMA
from supervisor.artifacts import Campaign, FROZEN, checksums
from supervisor.campaign import REPO, resume, utc
from supervisor.configuration import GIB, Invalid, canonical
from supervisor.provenance import capture
from supervisor.storage import StorageSuspended, policy

# Independently compute the publication envelope from the accepted limits.
KIB = 1024
ATTEMPT = (3 * 1024 + 256 * 64 + 3 * 64 + 6 * 64) * KIB
TERMINAL = 128 * KIB
OPEN = 64 * KIB


def size(path):
    return sum(item.stat().st_size for item in path.rglob("*") if item.is_file())


class StorageTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.config, self.schedule = smoke_plan()
        self.provenance = capture(REPO, SERVER, DRIVER, self.config, self.schedule)
        self.floor = 3 * GIB

    def campaign(self, budget, status=None, bad_sizes=False):
        campaign = Campaign.initialize(self.root, self.config, self.schedule, self.provenance, {}, policy(budget))
        if status is not None:
            campaign.session_start(1, {})
            for ordinal, row in enumerate(self.schedule["runs"]):
                key = {"logical_run_id": row["logical_run_id"], "attempt_id": "a0001", "generation": 1,
                       "group_id": row["group_id"]}
                path = campaign.start(key, row, utc())
                terminal = status if ordinal else "valid"
                outcome = fixture_outcome(path, row, self.config, terminal)
                if terminal != "valid":
                    with (path / "driver.stderr").open("ab") as stream:
                        stream.write(b"a" * (63 * KIB))
                context = patch.object(campaign, "raw_sizes", return_value={}) if bad_sizes else nullcontext()
                with context:
                    campaign.finish(key, outcome | {"schema": RESULTS_SCHEMA, "attempt": key,
                                                    "ended_utc": utc(), "performance_eligible": False,
                                                    "executable_identity_rechecked": True})
            campaign.session_end(1, status, "controlled stop", {})
        return campaign

    def resume(self, campaign, free, **kwargs):
        def observations(paths):
            available = free() if callable(free) else free
            return {key: {"available_bytes": available} for key in paths}

        with patch("supervisor.campaign.disks", side_effect=observations), \
                patch("supervisor.campaign.execute", side_effect=fixture_execute) as launch:
            return resume(campaign.path, **kwargs), launch.call_count

    def test_default_budget_compatible_with_smoke(self):
        campaign = self.campaign(250 * 1024 * KIB)
        self.assertEqual(self.resume(campaign, 8 * GIB), ("valid", 2))
        self.assertEqual(self.resume(campaign, 8 * GIB), ("valid", 0))

    def test_existing_evidence_exceeds_frozen_budget(self):
        campaign = self.campaign(1)
        self.assertGreater(size(campaign.path), 1)
        with patch("supervisor.campaign.execute") as launch:
            with self.assertRaisesRegex(StorageSuspended, "existing retained evidence"):
                resume(campaign.path)
            launch.assert_not_called()
        self.assertEqual(campaign.events.read_bytes(), b"")

    def test_next_attempt_hits_campaign_ceiling_before_launch(self):
        campaign = self.campaign(ATTEMPT - 1)
        with patch("supervisor.campaign.execute") as launch:
            with self.assertRaisesRegex(StorageSuspended, "remaining campaign budget"):
                resume(campaign.path)
            launch.assert_not_called()
        self.assertEqual(campaign.events.read_bytes(), b"")
        self.assertEqual(list(campaign.attempts.iterdir()), [])

    def test_terminal_reserve_rejects_attempt_that_would_otherwise_fit(self):
        campaign = self.campaign(ATTEMPT + OPEN + 24 * KIB)
        self.assertLess(size(campaign.path) + ATTEMPT + OPEN, campaign.storage_policy["budget_bytes"])
        self.assertGreater(size(campaign.path) + ATTEMPT + OPEN + TERMINAL, campaign.storage_policy["budget_bytes"])
        with self.assertRaisesRegex(StorageSuspended, "remaining campaign budget"):
            self.resume(campaign, 8 * GIB)
        self.assertEqual(list(campaign.seals.iterdir()), [])
        self.assertEqual(campaign.events.read_bytes(), b"")

    def test_insufficient_physical_free_disk_leaves_campaign_untouched(self):
        campaign = self.campaign(250 * 1024 * KIB)
        with self.assertRaisesRegex(StorageSuspended, "free disk"):
            self.resume(campaign, self.floor + 1)
        self.assertEqual(list(campaign.attempts.iterdir()), [])
        self.assertEqual(campaign.events.read_bytes(), b"")

    def test_physical_free_space_for_attempt_and_open_cannot_replace_terminal_reserve(self):
        campaign = self.campaign(250 * 1024 * KIB)
        stats = os.statvfs(campaign.path)
        overhead = (1 << 20) + 32 * max(stats.f_bsize, stats.f_frsize)
        free = self.floor + ATTEMPT + OPEN + overhead + TERMINAL - 1
        with self.assertRaisesRegex(StorageSuspended, "free disk"):
            self.resume(campaign, free)
        self.assertEqual(campaign.events.read_bytes(), b"")

    def test_logical_exhaustion_mid_session_preserves_completed_attempt(self):
        campaign = self.campaign(ATTEMPT + OPEN + TERMINAL + 24 * KIB)
        def produce(path, row, config, *args, **kwargs):
            result = fixture_execute(path, row, config, *args, **kwargs)
            for name in ("driver.stderr", "server.stderr"):
                (path / name).write_bytes(b"x" * (63 * KIB))
            return result

        with patch("supervisor.campaign.execute", side_effect=produce) as launch:
            self.assertEqual(resume(campaign.path), "storage_suspended")
            self.assertEqual(launch.call_count, 1)
            with self.assertRaisesRegex(StorageSuspended, "remaining campaign budget"):
                resume(campaign.path)
            self.assertEqual(launch.call_count, 1)
        history = campaign.replay(self.schedule, self.config)
        self.assertEqual(history.final_status, "storage_suspended")
        self.assertEqual(len(history.accepted), 1)
        self.assertEqual(len(list(campaign.attempts.glob("*/*"))), 1)
        self.assertLess(size(campaign.path), campaign.storage_policy["budget_bytes"])

    def test_external_drop_suspends_seals_and_resume_preserves_first_attempt(self):
        campaign = self.campaign(250 * 1024 * KIB)

        def free():
            return self.floor + 1 if campaign.runs.stat().st_size else 8 * GIB

        self.assertEqual(self.resume(campaign, free), ("storage_suspended", 1))
        first = next(campaign.attempts.glob("*/*/SHA256SUMS"))
        prior = first.read_bytes(), campaign.events.read_bytes(), campaign.runs.read_bytes()
        self.assertEqual(len(list(campaign.seals.iterdir())), 1)
        self.assertEqual(self.resume(campaign, 8 * GIB), ("valid", 1))
        self.assertEqual(first.read_bytes(), prior[0])
        self.assertTrue(campaign.events.read_bytes().startswith(prior[1]))
        self.assertTrue(campaign.runs.read_bytes().startswith(prior[2]))
        self.assertEqual(len(list(campaign.attempts.glob("*/*"))), 2)

    def test_failed_attempt_bytes_can_block_replacement(self):
        budget = ATTEMPT + TERMINAL + 2 * OPEN + 50 * KIB
        campaign = self.campaign(budget, "resource_invalid")
        group = self.schedule["runs"][0]["group_id"]
        original = {item.relative_to(campaign.path): item.read_bytes()
                    for item in campaign.path.rglob("*") if item.is_file()}
        with self.assertRaisesRegex(StorageSuspended, "remaining campaign budget"):
            self.resume(campaign, 8 * GIB, replace_group=group, reason="controlled recovery")
        self.assertEqual(original, {item.relative_to(campaign.path): item.read_bytes()
                                    for item in campaign.path.rglob("*") if item.is_file()})

    def test_replacement_accounts_for_superseded_evidence_and_uses_next_generation(self):
        campaign = self.campaign(ATTEMPT + TERMINAL + 2 * OPEN + 120 * KIB, "resource_invalid")
        group = self.schedule["runs"][0]["group_id"]
        before = size(campaign.path)
        self.assertEqual(self.resume(campaign, 8 * GIB, replace_group=group, reason="controlled recovery"),
                         ("valid", 2))
        self.assertGreater(size(campaign.path), before)
        self.assertEqual(len(list(campaign.attempts.glob("*/*"))), 4)
        self.assertEqual(campaign.replay(self.schedule, self.config).generation, {group: 2})

    def test_resume_cannot_expand_frozen_budget(self):
        campaign = self.campaign(250 * 1024 * KIB, "interrupted")
        with self.assertRaisesRegex(Invalid, "resume retained storage policy"):
            self.resume(campaign, 8 * GIB, expected_budget=300 * 1024 * KIB)
        self.assertEqual(len(list(campaign.seals.iterdir())), 1)

    def test_changed_policy_with_updated_root_checksums_still_conflicts_with_seal(self):
        campaign = self.campaign(250 * 1024 * KIB, "interrupted")
        location = campaign.path / "manifest.json"
        manifest = json.loads(location.read_bytes())
        manifest["storage_policy"]["budget_bytes"] += 1
        location.write_bytes(canonical(manifest))
        (campaign.path / "SHA256SUMS").write_bytes(checksums(campaign.path, FROZEN))
        with self.assertRaisesRegex(Invalid, "session storage policy identity"):
            self.resume(campaign, 8 * GIB)

    def test_corrupted_retained_sizes_fail_even_with_valid_checksums(self):
        campaign = self.campaign(250 * 1024 * KIB, "interrupted", bad_sizes=True)
        with self.assertRaisesRegex(Invalid, "retained raw artifact sizes"):
            self.resume(campaign, 8 * GIB)


def fixture_execute(path, row, config, *_args, **_kwargs):
    return fixture_outcome(path, row, config)
