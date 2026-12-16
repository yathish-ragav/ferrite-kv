"""Campaign orchestration and the fail-closed qualification boundary."""

from datetime import datetime, timezone
import os
from pathlib import Path
import platform
import subprocess
import time

from .artifacts import MAX_EVENTS, MAX_LINE, Campaign, document, mkdir
from .configuration import Invalid, canonical, exact, fields, identity, read_json, require
from .lifecycle import AttemptError, LaunchGuard, Stop, execute
from .provenance import BUILD_COMMANDS, capture, source, verify_executables
from .qualification import (PILOT, POLICY, STORAGE, binding, build_record, experiment_digest,
                            timestamp, validate_build)
from .schedule import generate
from .validation import fingerprint_checks, workload_fingerprints
from .readiness import COUNT, DENIED, PASS, collect, resource_status, scheduled
from .resources import ResourceInvalid, disks, host, memory, require_resources, static_host

from .storage import (ATTEMPT_RESERVE, PREPARATION_RESERVE, REPLACEMENT_RESERVE, SESSION_OPEN_RESERVE,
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


def poll_preparation(campaign, stop):
    stop.check()
    if os.path.lexists(campaign.suspend) or os.path.lexists(campaign.path.parent / "SUSPEND"):
        raise ResourceInvalid("operator suspension marker present")


def prepare_session(campaign, config, schedule, manifest, paths, number, stop, images):
    def poll():
        poll_preparation(campaign, stop)

    rows = []
    interruption = None
    prefix = campaign.seq
    try:
        poll()
        pilot_start(paths, config, campaign.suspend)
        with fingerprint_checks(poll):
            prepare_streams(schedule)
        poll()
        try:
            exact(verify_current(manifest["qualification"]["build"], *images), manifest["provenance"],
                  "post-descriptor provenance")
        except (Invalid, OSError, subprocess.SubprocessError) as error:
            raise AttemptError("provenance_mismatch", "post-descriptor provenance changed") from error
        for row in scheduled(lambda: collect(paths), poll):
            if len(canonical(campaign.event_record("preparation_sample", row))) > MAX_LINE:
                break
            item = row["observation"]
            available = item["disks"]["output"]["available_bytes"]
            check_free(campaign.path, available, 0, 3 * MAX_LINE + TERMINAL_RESERVE)
            campaign.event("preparation_sample", row)
            rows.append(row)
            poll()
            if resource_status(item, len(rows) in (1, COUNT)) != (PASS, PASS):
                raise ResourceInvalid("preparation resource floor")
            check_free(campaign.path, available, config["resources"]["disk_floor_bytes"],
                       PREPARATION_RESERVE - (len(rows) - 1) * MAX_LINE + TERMINAL_RESERVE)
    except AttemptError as error:
        interruption = error.category
    except StorageSuspended:
        interruption = "storage_suspended"
    except ResourceInvalid:
        interruption = "resource_invalid"
    free = disks(paths)["output"]["available_bytes"]
    check_free(campaign.path, free, 0, 2 * MAX_LINE + TERMINAL_RESERVE)
    record, seal = campaign.seal_preparation(manifest, number, rows, interruption, prefix)
    denied = interruption or DENIED.get(record["status"])
    if denied:
        raise AttemptError(denied, "preparation did not admit workload")

    def verify():
        campaign.verify_preparation(number, seal)

    return LaunchGuard(rows, identity(seal), verify, poll)


def execute_session(campaign, config, schedule, manifest, history, replace_group=None, reason=None,
                    approved=None, images=()):
    pilot = config["campaign_mode"] == "pilot"
    if pilot:
        require(approved is not None and approved["build"]["kind"] == "release",
                "timed execution is gated pending qualification")
        exact(manifest.get("qualification"), approved, "original pilot approval")
        exact(approved["policy"], POLICY, "current pilot policy")
        exact(str(campaign.path), approved["approval"]["destination"], "approved destination")
        exact(config, PILOT, "approved pilot")
        require(timestamp(approved["approval"]["approved_utc"]) <= timestamp(utc()),
                "pilot approval is in the future")
    else:
        exact(config["campaign_mode"], "smoke", "primary execution disabled")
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
    if not pilot:
        preflight(paths, config, campaign.suspend)
    storage_admission(campaign, config, manifest, paths, SESSION_OPEN_RESERVE + TERMINAL_RESERVE +
                      ATTEMPT_RESERVE + (REPLACEMENT_RESERVE if replacement else 0) +
                      (PREPARATION_RESERVE if pilot else 0),
                      4 + bool(replacement) + (COUNT + 1 if pilot else 0))

    status, detail = "valid", None
    number = history.session + 1
    with Stop() as stop:
        history.start_session(number)
        campaign.session_start(number, boundary(paths, provenance))
        guard = None
        try:
            if pilot:
                guard = prepare_session(campaign, config, schedule, manifest, paths, number, stop, images)
                stop.check()
                pilot_start(paths, config, campaign.suspend)
                storage_admission(campaign, config, manifest, paths, ATTEMPT_RESERVE + TERMINAL_RESERVE +
                                  (REPLACEMENT_RESERVE if replacement else 0), 3 + bool(replacement))
            if replacement:
                campaign.replace(replace_group, replacement["previous_generation"], replacement["reason"])
                campaign.replay_replace(history, replacement)
            for run in list(history.remaining()):
                stop.check()
                verify_attempt_identity(campaign, config, schedule, manifest)
                if pilot:
                    recheck(provenance, config, schedule)
                preflight(paths, config, campaign.suspend)
                storage_admission(campaign, config, manifest, paths, ATTEMPT_RESERVE + TERMINAL_RESERVE, 3)
                started_ns = guard.clock() if guard else time.monotonic_ns()
                attempt = history.attempt(run)
                path = campaign.start(attempt, run, utc())
                outcome = execute(path, run, config, provenance["executables"], paths,
                                  campaign.suspend, stop, started_ns=started_ns, storage_guard=True,
                                  launch_guard=guard)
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

                if not pilot:
                    cooldown(config["cooldown_seconds"], monitor)
        except AttemptError as error:
            status, detail = error.category, str(error)
        except StorageSuspended as error:
            if pilot and guard is None:
                # The preparation seal itself cannot be published safely.
                raise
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
        return execute_session(campaign, config, schedule, manifest, campaign.replay(schedule, config))


def resume(path, expected_config=None, replace_group=None, reason=None, expected_budget=None,
           timed_mode=None, approval_path=None):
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
        approved = None
        if config["campaign_mode"] != "smoke":
            require(config["campaign_mode"] == timed_mode == "pilot" and approval_path is not None and
                    "qualification" in manifest, "timed execution is gated pending qualification")
            approved = manifest["qualification"]
            exact(approved["policy"], POLICY, "current pilot policy")
            exact(document(approval_path), approved["approval"], "original pilot authorization")
            exact(str(campaign.path), approved["approval"]["destination"], "resume destination")
            require(approved["build"]["kind"] == "release", "synthetic authorization rejected")
            verify_current(approved["build"])
        else:
            require(timed_mode is None and approval_path is None, "unexpected timed smoke authorization")
        if approved is not None:
            with Stop() as stop, fingerprint_checks(lambda: poll_preparation(campaign, stop)):
                history = campaign.replay(schedule, config)
                stop.check()
        else:
            history = campaign.replay(schedule, config)
        history.resumable()
        provenance = manifest["provenance"]
        recheck(provenance, config, schedule)
        images = provenance["executables"]
        current = capture(REPO, images["server"]["path"], images["driver"]["path"], config, schedule)
        exact(current, provenance, "resume provenance")
        return execute_session(campaign, config, schedule, manifest, history, replace_group, reason, approved)


def timed_gate(mode, authorization, config, schedule, server, driver, build_path, qualification):
    """Compatibility check for the retired v1 proposals. Always denies execution."""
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


def release_build():
    """Create a fresh target and publishable completion record only after both builds succeed."""
    target = os.environ.get("CARGO_TARGET_DIR")
    require(target and Path(target).is_absolute() and not os.environ.get("CARGO_BUILD_TARGET"),
            "set an absolute fresh CARGO_TARGET_DIR for a native build")
    target = Path(target)
    require(not os.path.lexists(target), "build target must be new")
    parent = external(target.parent)
    require(str(parent / target.name) == os.environ["CARGO_TARGET_DIR"], "canonical target required")
    before = source(REPO, production=True)
    exact(before["revision"], before["upstream_revision"], "accepted build revision")
    exact(before["branch"], "m2/command-storage", "accepted branch")
    experiment = experiment_digest(REPO)
    started = utc()
    mkdir(target)
    for command in BUILD_COMMANDS:
        preflight(disk_paths(parent), PILOT, parent / "SUSPEND")
        subprocess.run(command, cwd=REPO, check=True, timeout=1800)
    provenance = capture(REPO, target / "release/ferrite-kv", target / "release/examples/exp002",
                         PILOT, generate(PILOT))
    exact(provenance["source"], before, "source during build")
    exact(experiment_digest(REPO), experiment, "experiment during build")
    return validate_build(build_record(provenance, experiment, started, utc()))


def verify_current(build, server=None, driver=None):
    validate_build(build)
    exact(build["kind"], "release", "real release required")
    images = build["executables"]
    current = capture(REPO, server or images["server"]["path"], driver or images["driver"]["path"],
                      PILOT, generate(PILOT))
    match_current(build, current, experiment_digest(REPO))
    return current


def match_current(build, current, experiment):
    for name in ("executables", "source", "build"):
        exact(current[name], build[name], f"current {name}")
    exact(experiment, build["experiment_sha256"], "current experiment sources")


def pilot_start(paths, config, suspend):
    limits = config["resources"] | {"minimum_available_memory_bytes": POLICY["memory"]["start_bytes"]}
    observation = {"disks": disks(paths), "memory": memory()}
    require_resources(observation, limits, suspend)
    if observation["memory"]["swap_total_bytes"] != POLICY["memory"]["swap_bytes"]:
        raise ResourceInvalid("pilot requires observed zero swap capacity")


def prepare_streams(schedule):
    # Populate the bounded verifier cache before any timed children. Full
    # reconstruction during admission would otherwise leave a telemetry gap.
    for row in schedule["runs"]:
        workload_fingerprints(row, 163840)


def new_pilot(args, config, schedule, on_created):
    require(args.authorize_timed == "pilot" and args.authorization and args.build_evidence and
            args.policy and args.output_root, "pilot requires explicit authorization, build, policy and output")
    exact(config, PILOT, "frozen pilot plan")
    exact(schedule, generate(PILOT), "frozen pilot schedule")
    approved = binding(document(args.build_evidence), document(args.policy), document(args.authorization))
    require(timestamp(approved["approval"]["approved_utc"]) <= timestamp(utc()),
            "pilot approval is in the future")
    root = external(args.output_root)
    destination = root / approved["approval"]["campaign_id"]
    exact(str(destination), approved["approval"]["destination"], "approved pilot destination")
    require(not os.path.lexists(destination), "campaign exists, use authorized resume")
    paths = disk_paths(root)
    provenance = verify_current(approved["build"], args.server, args.driver)
    observations = static_host(config["server_workers"], [row["driver_workers"] for row in schedule["runs"]])
    campaign = Campaign.initialize(root, config, schedule, provenance, observations, STORAGE,
                                   disks(paths)["output"]["available_bytes"], approved)
    on_created(campaign.path)
    with campaign.lock():
        config, schedule, manifest = campaign.read_frozen()
        history = campaign.replay(schedule, config)
        require(history.session == 0, "campaign already started, use authorized resume")
        return execute_session(campaign, config, schedule, manifest, history, approved=approved,
                               images=(args.server, args.driver))
