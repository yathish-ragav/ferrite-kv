"""Command-line entry points for validation, correctness and evidence review."""

import argparse
from pathlib import Path
import subprocess
import sys

from .artifacts import Campaign, publish
from .campaign import external, new_smoke, resume, timed_gate
from .configuration import Invalid, canonical, default_config, identity, read_json, require, validate
from .lifecycle import AttemptError
from .resources import ResourceInvalid
from .schedule import generate


def parser():
    cli = argparse.ArgumentParser(description=__doc__)
    modes = cli.add_subparsers(dest="mode", required=True)
    for mode in ("validate", "export"):
        command = modes.add_parser(mode)
        command.add_argument("--config", type=Path, required=True)
        if mode == "export":
            command.add_argument("--output", type=Path, required=True)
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
    for mode in ("pilot", "primary"):
        command = modes.add_parser(mode)
        command.add_argument("--config", type=Path, required=True)
        command.add_argument("--authorize-timed", choices=("pilot", "primary"))
        command.add_argument("--server", type=Path, required=True)
        command.add_argument("--driver", type=Path, required=True)
        command.add_argument("--build-evidence", type=Path)
        if mode == "primary":
            command.add_argument("--pilot-qualification", type=Path)
    return cli


def report(value):
    print(canonical(value).decode("ascii").rstrip("\n"), flush=True)


def main(argv=None):
    args = parser().parse_args(argv)
    try:
        if args.mode in ("validate", "export", "pilot", "primary"):
            config = validate(read_json(args.config))
            schedule = generate(config)
            if args.mode in ("pilot", "primary"):
                timed_gate(args.mode, args.authorize_timed, config, schedule, args.server, args.driver,
                           args.build_evidence, getattr(args, "pilot_qualification", None))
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
                            args.expect_evidence_budget_bytes)
        else:
            config = validate(default_config("smoke"))
            status = new_smoke(args.output_root, args.server, args.driver, config, generate(config),
                               lambda path: report({"campaign": str(path), "performance_eligible": False}),
                               args.evidence_budget_bytes)
        report({"status": status})
        return {"valid": 0, "interrupted": 130}.get(status, 1)
    except ResourceInvalid as error:
        print(f"exp002: resource_invalid: {error}", file=sys.stderr)
        return 1
    except AttemptError as error:
        print(f"exp002: {error.category}: {error}", file=sys.stderr)
        return 130 if error.category == "interrupted" else 1
    except (Invalid, OSError, subprocess.SubprocessError) as error:
        print(f"exp002: {error}", file=sys.stderr)
        return 2
