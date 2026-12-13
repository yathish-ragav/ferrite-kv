"""Campaign orchestration and the fail-closed qualification boundary."""

from datetime import datetime, timezone
import os
from pathlib import Path
import platform
import subprocess
import time

from .artifacts import MAX_EVENTS, Campaign
from .configuration import Invalid, exact, fields, identity, read_json, require
from .lifecycle import AttemptError, Stop, execute
from .provenance import capture, source, verify_executables
from .resources import ResourceInvalid, disks, host, memory, require_resources

from .storage import (ATTEMPT_RESERVE, REPLACEMENT_RESERVE, SESSION_OPEN_RESERVE,
                      TERMINAL_RESERVE, StorageSuspended, admit, check_free, inventory,
                      policy, retained)

REPO = Path(__file__).resolve().parents[4]


def utc():
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds")


def external(path):
    path = path.resolve(strict=True)
    for protected in (REPO, (Path.home() / "Developer/ferrite-evidence").resolve()):
        require(not path.is_relative_to(protected), "execution evidence must be outside protected trees")
    require(path.is_dir(), "output must be an existing directory")
    return path


def disk_paths(output):
    paths = {"output": output, "repository": REPO}
    target = os.environ.get("CARGO_TARGET_DIR")
    if target:
        resolved = Path(target).resolve()
        while not resolved.exists():
            resolved = resolved.parent
        paths["build_target"] = resolved
    return paths


def boundary(paths, provenance):
    return {"utc": utc(), "disks": disks(paths), "memory": memory(),
            "source_sha256": identity(provenance["source"]),
            "executables_sha256": identity(provenance["executables"])}


def recheck(provenance, config, schedule):
    try:
        verify_executables(provenance["executables"])
        exact(identity(config), provenance["configuration_sha256"], "approved configuration")
        exact(identity(schedule), provenance["schedule_sha256"], "frozen schedule")
        exact(source(REPO, production=config["campaign_mode"] != "smoke"),
              provenance["source"], "recorded source state")
    except (Invalid, OSError, subprocess.SubprocessError) as error:
        raise AttemptError("provenance_mismatch", f"campaign identity check failed ({error})") from error


def verify_attempt_identity(campaign, config, schedule, manifest):
    try:
        verify_executables(manifest["provenance"]["executables"])
        exact(campaign.read_frozen(), (config, schedule, manifest), "frozen evidence")
    except (Invalid, OSError) as error:
        raise AttemptError("provenance_mismatch", f"attempt identity check failed ({error})") from error


def preflight(paths, config, suspend):
    require_resources({"disks": disks(paths), "memory": memory()}, config["resources"], suspend)


def cooldown(seconds, check):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        check()
        time.sleep(min(0.2, max(0, end - time.monotonic())))


def storage_admission(campaign, config, manifest, paths, reserve, event_slots):
    if campaign.seq + event_slots > MAX_EVENTS:
        raise StorageSuspended("insufficient journal slots for publication")
    storage = manifest.get("storage_policy")
    require(storage is not None, "historical campaign has no frozen admission policy")
    used = retained(inventory(campaign.path))
    available = disks(paths)["output"]["available_bytes"]
    admit(campaign.path, storage, used, available, config["resources"]["disk_floor_bytes"], reserve)


def execute_smoke(campaign, config, schedule, manifest, history, replace_group=None, reason=None):
    require(config["campaign_mode"] == "smoke", "timed execution is gated pending qualification")
    history.resumable()
    provenance = manifest["provenance"]
    paths = disk_paths(campaign.path)
    require(platform.system() == "Linux", "execution requires Linux procfs ownership checks")
    recheck(provenance, config, schedule)
    replacement = None
    if replace_group is not None:
        generation = history.can_replace(replace_group)
        require(type(reason) is str and 0 < len(reason.strip()) <= 512, "replacement requires a reason")
        replacement = {"group_id": replace_group, "previous_generation": generation,
                       "active_generation": generation + 1, "reason": reason.strip()}
    elif history.last and history.last["status"] == "resource_invalid":
        attempt = history.last["attempt"]
        require(attempt["generation"] != history.current_generation(attempt["group_id"]),
                "resource invalidation requires explicit replacement of the entire matched group")
    if not replacement and not any(history.remaining()):
        return "valid"
    preflight(paths, config, campaign.suspend)
    storage_admission(campaign, config, manifest, paths, SESSION_OPEN_RESERVE + TERMINAL_RESERVE +
                      ATTEMPT_RESERVE + (REPLACEMENT_RESERVE if replacement else 0),
                      4 + bool(replacement))

    status, detail = "valid", None
    number = history.session + 1
    with Stop() as stop:
        history.start_session(number)
        campaign.session_start(number, boundary(paths, provenance))
        if replacement:
            campaign.replace(replace_group, replacement["previous_generation"], replacement["reason"])
            campaign.replay_replace(history, replacement)
        try:
            for run in list(history.remaining()):
                stop.check()
                verify_attempt_identity(campaign, config, schedule, manifest)
                preflight(paths, config, campaign.suspend)
                storage_admission(campaign, config, manifest, paths, ATTEMPT_RESERVE + TERMINAL_RESERVE, 3)
                started = time.monotonic()
                attempt = history.attempt(run)
                path = campaign.start(attempt, run, utc())
                outcome = execute(path, run, config, provenance["executables"], paths,
                                  campaign.suspend, stop, started=started, storage_guard=True)
                verified = False
                try:
                    verify_attempt_identity(campaign, config, schedule, manifest)
                    verified = True
                except AttemptError as error:
                    outcome["prior_result"] = {"status": outcome["status"], "reason": outcome["reason"],
                                               "prior_result": outcome["prior_result"]}
                    outcome.update(status=error.category, reason=str(error), report_summary=None)
                campaign.finish(attempt, outcome | {"schema": manifest["schema"], "attempt": attempt,
                                                    "executable_identity_rechecked": verified,
                                                    "ended_utc": utc(), "performance_eligible": False})
                status, detail = outcome["status"], outcome["reason"]
                if status != "valid":
                    break

                def monitor():
                    stop.check()
                    preflight(paths, config, campaign.suspend)

                cooldown(config["cooldown_seconds"], monitor)
        except AttemptError as error:
            status, detail = error.category, str(error)
        except StorageSuspended as error:
            status, detail = "storage_suspended", str(error)
        except ResourceInvalid as error:
            status, detail = "resource_invalid", str(error)
        try:
            recheck(provenance, config, schedule)
            if status == "valid":
                stop.check()
        except AttemptError as error:
            status, detail = error.category, str(error)
        terminal = boundary(paths, provenance)
        # The floor stops new work. Under outside consumption, still try to
        # preserve an open session if its emergency publication space remains.
        check_free(campaign.path, terminal["disks"]["output"]["available_bytes"], 0, TERMINAL_RESERVE)
        campaign.session_end(number, status, detail, terminal)
    return status


def new_smoke(parent, server, driver, config, schedule, on_created, budget=None):
    parent = external(parent)
    paths = disk_paths(parent)
    preflight(paths, config, parent / "SUSPEND")
    provenance = capture(REPO, server, driver, config, schedule)
    observations = host(paths, config["server_workers"], [run["driver_workers"] for run in schedule["runs"]])
    storage = policy(config["resources"]["planning_evidence_bytes"] if budget is None else budget)
    campaign = Campaign.initialize(parent, config, schedule, provenance, observations, storage,
                                   observations["disks"]["output"]["available_bytes"])
    on_created(campaign.path)
    with campaign.lock():
        config, schedule, manifest = campaign.read_frozen()
        return execute_smoke(campaign, config, schedule, manifest, campaign.replay(schedule, config))


def resume(path, expected_config=None, replace_group=None, reason=None, expected_budget=None):
    campaign = Campaign(external(path))
    with campaign.lock():
        config, schedule, manifest = campaign.read_frozen()
        if expected_config is not None:
            exact(expected_config, config, "resume configuration")
        storage = manifest.get("storage_policy")
        if expected_budget is not None:
            exact(storage, policy(expected_budget), "resume retained storage policy")
        used = retained(inventory(campaign.path))
        if storage is not None and used.logical_bytes > storage["budget_bytes"]:
            raise StorageSuspended("existing retained evidence exceeds the frozen campaign budget")
        history = campaign.replay(schedule, config)
        history.resumable()
        require(config["campaign_mode"] == "smoke", "timed execution is gated pending qualification")
        provenance = manifest["provenance"]
        recheck(provenance, config, schedule)
        images = provenance["executables"]
        current = capture(REPO, images["server"]["path"], images["driver"]["path"], config, schedule)
        exact(current, provenance, "resume provenance")
        return execute_smoke(campaign, config, schedule, manifest, history, replace_group, reason)


def timed_gate(mode, authorization, config, schedule, server, driver, build_path, qualification):
    """Validate the future evidence bindings while withholding execution in this revision."""
    require(authorization == mode and config["campaign_mode"] == mode,
            "timed execution requires explicit matching mode and authorization")
    require(build_path is not None, "timed execution requires qualified build evidence")
    if mode == "primary":
        require(qualification is not None, "primary execution requires recorded pilot qualification")
    provenance = capture(REPO, server, driver, config, schedule)
    build = fields(read_json(build_path), "schema decision source_revision lockfile_sha256 "
                   "executables procedure build_environment_sha256 rustc cargo", "build evidence")
    exact(build["schema"], "exp002-build-evidence-v1", "build evidence schema")
    exact(build["decision"], "qualified", "build decision")
    exact(build["source_revision"], provenance["source"]["revision"], "qualified revision")
    exact(build["lockfile_sha256"], provenance["source"]["lockfile_sha256"], "qualified lockfile")
    exact(build["executables"], provenance["executables"], "qualified executables")
    for field, recorded in (("procedure", "procedure"),
                            ("build_environment_sha256", "environment_sha256"),
                            ("rustc", "rustc"), ("cargo", "cargo")):
        exact(build[field], provenance["build"][recorded], f"qualified build {field}")
    if mode == "primary":
        pilot = fields(read_json(qualification), "schema decision primary_configuration_sha256 "
                       "primary_schedule_sha256 build_evidence_sha256 pilot_evidence_sha256",
                       "pilot qualification")
        exact(pilot["schema"], "exp002-pilot-qualification-v1", "pilot qualification schema")
        exact(pilot["decision"], "approved", "pilot qualification decision")
        exact(pilot["primary_configuration_sha256"], identity(config), "qualified configuration")
        exact(pilot["primary_schedule_sha256"], identity(schedule), "qualified schedule")
        exact(pilot["build_evidence_sha256"], identity(build), "pilot-qualified build")
        digest = pilot["pilot_evidence_sha256"]
        require(type(digest) is str and len(digest) == 64 and
                all(letter in "0123456789abcdef" for letter in digest), "invalid pilot evidence digest")
    raise Invalid("timed execution is disabled pending qualification policy and engineering review")
