import hashlib
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from _support import smoke_plan
from supervisor.artifacts import Campaign, FROZEN, checksums
from supervisor.campaign import REPO, resume, timed_gate
from supervisor.configuration import Invalid, canonical, default_config, identity
from supervisor.lifecycle import AttemptError
from supervisor.provenance import capture, executable, sha256, source, verify_executables
from supervisor.schedule import generate


class ProvenanceTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.server = self.root / "release-image"
        shutil.copy2(sys.executable, self.server)
        self.driver = Path("/bin/true")
        self.config, self.schedule = smoke_plan()

    def make_campaign(self):
        observed = capture(REPO, self.server, self.driver, self.config, self.schedule)
        return Campaign.initialize(self.root, self.config, self.schedule, observed, {})

    def test_streamed_hash_and_resolved_executable(self):
        path = self.root / "payload"
        data = b"x" * (2 * (1 << 20) + 37)
        path.write_bytes(data)
        self.assertEqual(sha256(path), hashlib.sha256(data).hexdigest())
        alias = self.root / "arbitrary-file-name"
        alias.symlink_to(self.server)
        observed = executable(alias)
        self.assertEqual(observed["path"], str(self.server))
        self.assertEqual(observed["sha256"], sha256(self.server))
        self.assertEqual(observed["size_bytes"], self.server.stat().st_size)

    def test_binary_change_detected_even_at_same_path(self):
        old = executable(self.server)
        with self.server.open("ab") as stream:
            stream.write(b"change")
        with self.assertRaisesRegex(Invalid, "server executable identity changed"):
            verify_executables({"server": old})

    def test_production_rejects_dirty_source_without_touching_project_git(self):
        repo = self.root / "repo"
        repo.mkdir()

        def git(*args):
            subprocess.run(("git", "-C", repo, *args), check=True, capture_output=True, timeout=5)

        git("init", "-b", "fixture")
        lockfile = repo / "Cargo.lock"
        lockfile.write_text("fixture\n", encoding="ascii")
        git("add", "Cargo.lock")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "fixture")
        git("branch", "upstream-fixture")
        git("branch", "--set-upstream-to=upstream-fixture")
        self.assertTrue(source(repo, production=True)["clean"])
        lockfile.write_text("dirty\n", encoding="ascii")
        (repo / "untracked.py").write_text("fixture\n", encoding="ascii")
        with self.assertRaisesRegex(Invalid, "clean committed"):
            source(repo, production=True)
        entries = {item["path"]: item["status"] for item in source(repo)["changes"]}
        self.assertEqual(entries, {"Cargo.lock": " M", "untracked.py": "??"})

    def test_resume_rejects_changed_binary_and_external_configuration(self):
        campaign = self.make_campaign()
        with self.assertRaisesRegex(Invalid, "resume configuration"):
            resume(campaign.path, default_config("primary"))
        with self.server.open("ab") as stream:
            stream.write(b"change")
        with self.assertRaisesRegex(AttemptError, "executable identity changed"):
            resume(campaign.path)

    def test_missing_provenance_and_schedule_identity_mismatch(self):
        for missing in (True, False):
            with self.subTest(missing=missing):
                campaign = self.make_campaign()
                config, schedule, manifest = campaign.read_frozen()
                if missing:
                    del manifest["provenance"]["executables"]
                else:
                    manifest["provenance"]["schedule_sha256"] = identity(config)
                (campaign.path / "manifest.json").write_bytes(canonical(manifest))
                (campaign.path / "SHA256SUMS").write_bytes(checksums(campaign.path, FROZEN))
                with self.assertRaises(Invalid):
                    campaign.read_frozen()

    def test_resume_rejects_source_identity_mismatch(self):
        campaign = self.make_campaign()
        with patch("supervisor.campaign.source", return_value=self.make_campaign().read_frozen()[2]["provenance"]["source"]
                   | {"revision": "0" * 40}):
            with self.assertRaisesRegex(AttemptError, "source state"):
                resume(campaign.path)

    def test_qualification_binds_config_schedule_and_build_then_still_blocks(self):
        config = default_config("primary")
        schedule = generate(config)
        reference = capture(REPO, self.server, self.driver, self.config, self.schedule)
        build = {"schema": "exp002-build-evidence-v1", "decision": "qualified",
                 "source_revision": reference["source"]["revision"],
                 "lockfile_sha256": reference["source"]["lockfile_sha256"],
                 "executables": reference["executables"], "procedure": reference["build"]["procedure"],
                 "build_environment_sha256": reference["build"]["environment_sha256"],
                 "rustc": reference["build"]["rustc"], "cargo": reference["build"]["cargo"]}
        pilot = {"schema": "exp002-pilot-qualification-v1", "decision": "approved",
                 "primary_configuration_sha256": identity(config),
                 "primary_schedule_sha256": identity(schedule),
                 "build_evidence_sha256": identity(build), "pilot_evidence_sha256": "a" * 64}
        build_path, pilot_path = self.root / "build.json", self.root / "pilot-decision.json"
        build_path.write_bytes(canonical(build))
        with patch("supervisor.campaign.capture", return_value=reference):
            pilot_path.write_bytes(canonical(pilot | {"primary_schedule_sha256": "a" * 64}))
            with self.assertRaisesRegex(Invalid, "qualified schedule"):
                timed_gate("primary", "primary", config, schedule, self.server, self.driver,
                           build_path, pilot_path)
            pilot_path.write_bytes(canonical(pilot))
            with self.assertRaisesRegex(Invalid, "disabled pending qualification"):
                timed_gate("primary", "primary", config, schedule, self.server, self.driver,
                           build_path, pilot_path)
