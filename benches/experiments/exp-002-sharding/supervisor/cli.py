"""Command-line entry points for validation, correctness and evidence review."""

import argparse
from pathlib import Path
import subprocess
import sys
from uuid import uuid4

from .artifacts import Campaign, document, publish
from .campaign import external, new_pilot, new_smoke, release_build, resume, utc, verify_current
from .configuration import Invalid, canonical, default_config, exact, identity, read_json, require, validate
from .lifecycle import AttemptError
from .schedule import generate
from .qualification import PILOT, POLICY, PRIMARY, authorization, timestamp
from .resources import ResourceInvalid, disks
from .storage import StorageSuspended, check_free


def parser():
    cli = argparse.ArgumentParser(description=__doc__)
    modes = cli.add_subparsers(dest="mode", required=True)
    for mode in ("validate", "export"):
        command = modes.add_parser(mode)
        command.add_argument("--config", type=Path, required=True)
        if mode == "export":
            command.add_argument("--output", type=Path, required=True)
    for name in ("build-release", "export-policy", "approve-pilot"):
        command = modes.add_parser(name)
        command.add_argument("--output", required=True, type=Path)
        if name == "approve-pilot":
            command.add_argument("--output-root", required=True, type=Path)
            command.add_argument("--operator", required=True)
            command.add_argument("--approve", required=True, choices=("pilot",))
            command.add_argument("--build-evidence", required=True, type=Path)
            command.add_argument("--policy", required=True, type=Path)
    smoke = modes.add_parser("smoke")
    smoke.add_argument("--output-root", type=Path, required=True)
    smoke.add_argument("--server", type=Path, required=True)
    smoke.add_argument("--driver", type=Path, required=True)
    smoke.add_argument("--evidence-budget-bytes", type=int)
    for mode in ("verify", "resume"):
        command = modes.add_parser(mode)
        command.add_argument("--campaign", type=Path, required=True)
        if mode == "resume":
            command.add_argument("--config", type=Path)
            command.add_argument("--expect-evidence-budget-bytes", type=int)
            command.add_argument("--replace-group")
            command.add_argument("--reason")
            command.add_argument("--authorization", type=Path)
            command.add_argument("--authorize-timed", choices=("pilot",))
    for mode in ("pilot", "primary"):
        command = modes.add_parser(mode)
        command.add_argument("--config", type=Path, required=True)
        command.add_argument("--authorize-timed", choices=("pilot", "primary"))
        command.add_argument("--server", type=Path, required=True)
        command.add_argument("--driver", type=Path, required=True)
        command.add_argument("--build-evidence", type=Path)
        command.add_argument("--authorization", type=Path)
        command.add_argument("--output-root", type=Path)
        command.add_argument("--policy", type=Path)
        if mode == "primary":
            command.add_argument("--pilot-campaign", type=Path)
            command.add_argument("--pilot-qualification", type=Path)
    return cli


def report(value):
    print(canonical(value).decode("ascii").rstrip("\n"), flush=True)


def issue(args):
    destination = external(args.output.parent) / args.output.name
    if args.mode == "build-release":
        record = release_build()
    elif args.mode == "export-policy":
        record = POLICY
    else:
        exact(document(args.policy), POLICY, "qualification policy")
        build = document(args.build_evidence)
        verify_current(build)
        root = external(args.output_root)
        campaign = root / f"{generate(PILOT)['plan_id']}-{uuid4().hex}"
        record = authorization(build, "pilot", campaign, args.operator, utc())
    raw = canonical(record)
    require(len(raw) <= 65536, "qualification input exceeds bound")
    publish(destination, raw)
    report({"sha256": identity(record), "path": str(destination), "campaign": record.get("destination")})


def primary_contract(args, config):
    from analysis.evidence import load
    from analysis.qualification import evaluate

    require(args.authorize_timed == "primary" and args.pilot_campaign and args.pilot_qualification and
            args.policy and args.build_evidence and args.authorization and args.output_root,
            "primary requires explicit authorization and sealed pilot evidence")
    exact(config, PRIMARY, "approved primary configuration")
    exact(document(args.policy), POLICY, "primary qualification policy")
    snapshot = load(args.pilot_campaign)
    decision = evaluate(snapshot)
    exact(snapshot.manifest["qualification"]["policy"], POLICY, "current pilot policy")
    exact(document(args.pilot_qualification, 262144), decision, "recomputed pilot qualification")
    require(decision["eligible_for_primary_approval"], "primary requires a qualifying real pilot")
    build = document(args.build_evidence)
    exact(build, snapshot.manifest["qualification"]["build"], "pilot-qualified build")
    record = document(args.authorization)
    require(type(record) is dict and type(record.get("campaign_id")) is str,
            "missing primary authorization")
    root = external(args.output_root)
    destination = root / record["campaign_id"]
    exact(destination.parent, root, "primary output root")
    expected = authorization(build, "primary", destination, record.get("operator"),
                             record.get("approved_utc"), decision)
    exact(record, expected, "primary authorization")
    require(timestamp(record["approved_utc"]) <= timestamp(utc()), "primary approval is in the future")
    require(not destination.exists(), "primary destination already exists")
    check_free(root, disks({"output": root})["output"]["available_bytes"],
               POLICY["storage"]["floor_bytes"], record["projected_bytes"])
    verify_current(build, args.server, args.driver)
    raise Invalid("primary execution is disabled")


def main(argv=None):
    args = parser().parse_args(argv)
    try:
        if args.mode in ("build-release", "export-policy", "approve-pilot"):
            issue(args)
            return 0
        if args.mode in ("validate", "export", "pilot", "primary"):
            config = validate(read_json(args.config))
            schedule = generate(config)
            if args.mode == "primary":
                primary_contract(args, config)
            if args.mode == "pilot":
                status = new_pilot(args, config, schedule, lambda path: report({"campaign": str(path)}))
                report({"status": status})
                return {"valid": 0, "interrupted": 130}.get(status, 1)
            if args.mode == "export":
                publish(args.output, canonical(schedule))
            report({"configuration_sha256": identity(config), "schedule_sha256": identity(schedule),
                    "plan_id": schedule["plan_id"], "runs": len(schedule["runs"])})
            return 0
        if args.mode == "verify":
            campaign = Campaign(external(args.campaign))
            with campaign.lock(shared=True):
                config, schedule, manifest = campaign.read_frozen()
                history = campaign.replay(schedule, config)
                report({"campaign": str(campaign.path), "sessions": history.session,
                        "valid_attempts": campaign.run_count, "status": history.final_status,
                        "active_generations": history.generation,
                        "remaining_logical_runs": sum(1 for _ in history.remaining()),
                        "performance_eligible": manifest["performance_eligible"]})
            return 0
        if args.mode == "resume":
            require(bool(args.replace_group) == (args.reason is not None),
                    "--replace-group and --reason must be supplied together")
            expected = validate(read_json(args.config)) if args.config else None
            status = resume(args.campaign, expected, args.replace_group, args.reason,
                            args.expect_evidence_budget_bytes, args.authorize_timed, args.authorization)
        else:
            config = validate(default_config("smoke"))
            status = new_smoke(args.output_root, args.server, args.driver, config, generate(config),
                               lambda path: report({"campaign": str(path), "performance_eligible": False}),
                               args.evidence_budget_bytes)
        report({"status": status})
        return {"valid": 0, "interrupted": 130}.get(status, 1)
    except StorageSuspended as error:
        print(f"exp002: storage_suspended: {error}", file=sys.stderr)
        return 1
    except ResourceInvalid as error:
        print(f"exp002: resource_invalid: {error}", file=sys.stderr)
        return 1
    except AttemptError as error:
        print(f"exp002: {error.category}: {error}", file=sys.stderr)
        return 130 if error.category == "interrupted" else 1
    except (Invalid, OSError, subprocess.SubprocessError) as error:
        print(f"exp002: {error}", file=sys.stderr)
        return 2
