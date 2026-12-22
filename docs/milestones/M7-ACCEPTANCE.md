# M7 — Reliability and observability acceptance

## Decision

Functional acceptance within the exercised reliability contract is supported
by the accepted M7A–M7G checkpoints and final independent-host verification.
This records the acceptance of the tested revision, not qualification of
the developer laptop or an unconditional guarantee for every deployment.
Consolidation and main-branch CI are recorded below.

## Exact verification evidence

- Accepted M7G source: `91e2e5739c41de89ad37eb214406232240f85d0f`.
- Final verified revision: `1df2523fc672cfed655c1b0871b8b9c797cdf57d`.
- [Standard CI #84](https://github.com/yathish-ragav/ferrite-kv/actions/runs/51007920515):
  all 478 default tests passed (396 library, 12 executable, 42 runtime,
  28 TCP); formatting, compilation, Clippy, release and benchmark syntax
  checks passed.
- [Hosted verification #3](https://github.com/yathish-ragav/ferrite-kv/actions/runs/51007920553):
  final protocol verification, bounded diagnostic checks, supervisor
  qualification, collection and artifact retention all passed.
- The verified summary reported 100,000 executions for each of the two
  protocol verification targets. These are bounded observations, not a
  claim of exhaustive input coverage or absence of all defects.
- Final hosted artifact: `m7c-verification-51007920553-1.zip`, artifact
  ID `17524779371`, SHA-256
  `7d089d5b71a4415dce832930f55273dcc335a23b5d2817f55c499a53a6e576a5`.
  The operator verified this digest and preserved the archive privately.
  The private key and raw generated inputs are not included in this record.

The initial final-verification attempt was incomplete because the encoder's
diagnostic output exceeded the 64 KiB capture limit despite successful
process termination. The reviewed diagnostic correction retained the
64 KiB per-stream stored-log limit, with lossless bounded compression for
routine progress records and verified decoded evidence. Five independent
synthetic diagnostic tests passed. The corrected hosted run passed.
This is an evidence-collection correction, not a production Rust fix.

## Deterministic scope

- [M7B](M7B-REVIEW.md): lifecycle, ownership and historical observations.
- [M7C](M7C-REVIEW.md): deterministic protocol and transport verification.
- [M7D](M7D-REVIEW.md): owner faults, recovery and crash boundaries.
- [M7E](M7E-REVIEW.md): runtime supervision and essential failures.
- [M7F](M7F-REVIEW.md): bounded reliability metrics.
- [M7G](M7G-REVIEW.md): integrated runtime and configuration verification;
  [configuration ledger](m7g/configuration-coverage.tsv) and
  [requirement evidence matrix](m7g/evidence-matrix.md).

## Historical observations and residual uncertainty

The historical M6F Busy-on-reopen and WouldBlock-in-reader observations,
M7B readiness observations, and M7E local recovery-readiness failures
retain their original records. Controlled coverage, corrected ownership
handling, bounded subprocess diagnostics and subsequent accepted independent
runs support functional acceptance, but do not establish the exact causes
of the historical schedules. The abnormal earlier standard CI #81 exit
also remains historical and unexplained; subsequent CI #82, #83 and #84
passed. No causal fix for that historical exit is claimed.

Independent review accepts the residual uncertainty for this bounded
functional milestone. Do not weaken assertions, retry away failures,
qualify the laptop on this evidence, or claim the unresolved schedules are
fixed. A new unexplained recurrence remains a failed run requiring
disposition. The historical records are retained.

## Main integration and post-merge verification

Pull request [#7](https://github.com/yathish-ragav/ferrite-kv/pull/7) merged
consolidated revision `42058d9041b395b79f836ec6cf72533ba9c633a4` into
`main` at `29fb7192b312383b793185ede780b4dbf9646f4a`. GitHub's commit comparison
reported no changed files between the consolidated and merged revisions.

- [CI #85](https://github.com/yathish-ragav/ferrite-kv/actions/runs/51038689738)
  passed on the consolidated revision.
- [CI #87](https://github.com/yathish-ragav/ferrite-kv/actions/runs/51043966695)
  attempt 1 failed during the library test suite. Formatting and compilation
  passed; the harness exited abnormally with status 1 and no consolidated
  test summary. Clippy and release compilation did not run. The zero-budget
  readiness diagnostic also appears in successful runs and does not by
  itself identify the failing test or its cause.
- One controlled rerun, attempt 2, passed all 478 default Rust tests
  (396 library, 12 executable, 42 runtime, 28 TCP), formatting, compilation,
  Clippy, release compilation and benchmark script syntax checks.
  Both outcomes are retained under the same run ID. The later success
  is bounded functional evidence, not a causal fix for attempt 1.

The merge and required CI rerun are complete. The initial CI #87 recurrence
remains an open reliability observation requiring disposition; it cannot
be attributed solely to the developer laptop, or classified as a test-only
or production defect on this evidence. Do not repeat unexplained failures
until green or weaken assertions to avoid them. Preserve the record in the
release risk review and investigate any actionable finding within its
owning subsystem.

## Integration and remaining project work

The one-time [executed review workflow](m7c/m7c-build-executed.yml) is
archived as documentation, not an active workflow. The standard Rust CI
and production source are unchanged by consolidation. Review-only evidence
and earlier failures remain available at their original revisions.

M8 and M9 are separate acceptance gates. EXP-002 remains historically
failed and unqualified; the M2 performance research obligations,
fair Redis comparisons, memory overhead, maintenance contention and final
release documentation remain open. No performance, hardware durability or
production-deployment claim follows from this milestone.
