#!/usr/bin/env python3
"""Entry point for the EXP-002 experiment supervisor."""

import sys

sys.dont_write_bytecode = True

if __name__ == "__main__":
    from supervisor.cli import main

    raise SystemExit(main())
