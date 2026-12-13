#!/usr/bin/env python3
"""Validate sealed EXP-002 evidence or export eligible pilot diagnostics."""

import argparse
from pathlib import Path
import sys

from analysis.evidence import SYNTHETIC, load
from analysis.outputs import publish
from analysis.qualification import evaluate
from supervisor.artifacts import publish as publish_record
from supervisor.configuration import canonical, require


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("validate", "pilot", "qualify", "primary"))
    parser.add_argument("--campaign", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--verify-current-executables", action="store_true")
    args = parser.parse_args(argv)
    if args.mode in ("pilot", "qualify", "primary") and args.output is None:
        parser.error("this report requires --output")
    try:
        snapshot = load(args.campaign, args.verify_current_executables)
        require(args.mode != "primary",
                "campaign is ineligible for primary performance analysis under results-v1")
        if args.mode == "qualify":
            destination = args.output.parent.resolve(strict=True) / args.output.name
            require(not destination.is_relative_to(args.campaign.resolve(strict=True)),
                    "decision must be outside campaign")
            decision = evaluate(snapshot)
            raw = canonical(decision)
            require(len(raw) <= 262144, "qualification decision exceeds bound")
            publish_record(destination, raw)
            print(decision["status"])
            return 0 if decision["status"] == "PASS" else 1
        if args.mode == "pilot":
            require(snapshot.validation["classification"] != SYNTHETIC,
                    "synthetic evidence is isolated from public pilot reporting")
        if args.output:
            publish(snapshot, args.campaign, args.output, "validation" if args.mode == "validate" else args.mode)
        sys.stdout.write(canonical(snapshot.validation).decode("ascii"))
        return 0
    except (OSError, ValueError) as error:
        print(f"exp002 analysis: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
