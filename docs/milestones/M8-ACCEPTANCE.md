# M8 — Descriptive performance acceptance

## Verification record (2026-12-23)

Tested revision: `dca2eb52b4b0f8c94a71e00af5961e600ecdd5d9`.
Local execution reported by the project owner; GitHub CI green reported
by the owner. The CI run identifier has not been independently verified.

| Suite | Distinct tests passed |
| --- | ---: |
| Default Rust | 478 |
| EXP-002 Rust | 23 |
| EXP-003 Rust | 4 |
| Differential harness self-tests | 17 |
| EXP-002 Python | 201 |
| EXP-003 Python | 75 |
| Total | 798 |

All Python suites passed in normal and optimized modes (1,091 total
executions including Rust). Initial EXP-002 discovery found zero tests;
the corrected discovery root `benches/experiments/exp-002-sharding/tests`
passed 201 tests in each mode. No new live Redis differential campaign
was performed. Formatting, locked all-target compilation, Clippy with
warnings denied, locked release build and clean-tree checks passed.
Local and remote M2–M6 baseline commits matched; the frozen M2 branch
remained at its accepted baseline.

Release executable SHA-256 at the tested revision:
`101900882b084e17dc6349927bbb13265c05136c7af7fcef1f93bd9de2970a8e`.
This is not the checksum of a future versioned release binary.

## Disposition

The [descriptive report](../FINAL-PERFORMANCE.md) records 108 completed
trials and 18 verified graceful recoveries. Local regression verification
is complete. Formal research qualification is not complete.

Functional release exception approved by the project owner on 2026-12-23:
retain EXP-002 historical FAIL and disabled primary execution; defer formal
EXP-003 qualification, single-client mixed and pure pipelined GET/SET rows,
and incomplete benchmark supervisor lifecycle fault coverage. Preserve
original thresholds, negative results and raw evidence. Independent
reproduction, external deployment and hardware power-loss qualification
remain unestablished. No production-readiness or general Redis-superiority
claim is authorized.

M9 release acceptance remains separate.

M8 is accepted for descriptive performance characterization and functional
release preparation only. Formal research qualification remains open.
