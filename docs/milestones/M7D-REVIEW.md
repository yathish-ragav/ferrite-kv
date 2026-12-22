# M7D fault and recovery verification review

## Entry and authorization

Entry branch `m7/reliability`, HEAD
`21b36df1dcd7a752878af7116843afb5450caa92`, matching the supplied accepted
430-test deterministic checkpoint and green CI #71. The tracked working tree
and index were initially clean. M7D was independently authorized after the
read-only R8–R10 coverage audit. The [roadmap](../ROADMAP.md#m7-reliability-gates)
records the approved sequencing deferral of the still-outstanding M7C
coverage-guided acceptance gate. That gate remains required for integrated
M7. No tooling or fuzz execution was part of M7D.

All five annotated functional tags and peeled commits match the historical
identity table in [RELIABILITY.md](../RELIABILITY.md#status-and-baseline).
ADR-006, ADR-008, ADR-009, ENG-001 closure, EXP-002 historical FAIL and the
research qualification restrictions remain in force. Existing untracked M7C
proposal/graph/manifest files and `fuzz/` were left untouched. The M7D
changes are unstaged and uncommitted.

## Implementation

The six independently reviewed increments are implemented in the existing
private owner, runtime and crash verification infrastructure.

1. Owner fault stages, reservation failures, byte-level write scripts and
   minimum applicable policy barriers now exercise ordinary effects in each
   format and format-2 composites. The existing storage snapshot oracle checks
   actual residency, deadlines, accounting, ring links and sampling index.
   The FIFO regression fails after victim removal with queued followers.
2. Initialization, recovery, checked close, repair stage and evidence
   revalidation faults use both formats and all applicable restart policies.
3. The M7B `Process` control channel drives real authenticated and disabled-auth
   TCP crash cases in all three format/effect configurations and all policies.
   A parent verifies the selected phase or delivered reply and SIGKILL exit.
4. Test-only phase selection reaches recovery, due and drain barriers and
   response-write boundaries. The latter pauses before writing or after a
   real two-byte TCP write of the five-byte mutation reply. SIGTERM initiates
   the real server drain before the parent kills the child at the selected
   owner checkpoint. The existing five-second internal deadlines remain.
5. Independent copies of actual pairs exercise valid prefix survival,
   synchronized shortfall, malformed/incomplete records, CRC, format,
   sequence, floor, marker and semantic victim inconsistencies. New repair
   tests preserve the captured source image and compare the exact evidence.
6. Real-file reopening across changed routing, memory policy, durability,
   time and ceilings uses the existing independent resident/accounting oracle.
   Literal RESP record construction and a bitwise CRC-32C provide an
   independent expected-record oracle for the new fault/crash cases.

See the [R8–R10 evidence matrix](m7d/evidence-matrix.md) for case counts,
applicability, existing coverage and outcomes. All fault controls are compiled
only in test builds. No production behavior, public API, dependencies, CI
configuration, persistence ordering or recovery contract changed.

## First failures and correction

- The first sandboxed owner-focused attempt failed trusted-path validation
  with `UnsafePath` on all three then-current tests. The original
  [sandbox log](m7d/first-failures/sandbox-unsafe-path.log) is preserved. The
  supported host was used for real ext4 tests without weakening path checks.
- The first supported-host attempt passed three of four tests and exposed an
  incorrect assumption in the new ordinary SET floor-fault case. A permanent
  ordinary SET need not sample wall time before appending. The new case now
  uses EXPIRE on a live resident to force dependent floor publication; a
  sampled composite still uses a pressure SET. The
  [original failing log](m7d/first-failures/ordinary-set-clock-assumption.log)
  is retained. No production defect was established.
- The final focused group passed eight tests, with 294 verified SIGKILL
  children. The two additional focused runs of the tightened recovery marker,
  initialization reopen and repair revalidation assertions each passed.
  Deliberate partial-application panics appear in the captured logs and are
  caught/asserted by the tests. They are expected fault-injection evidence.

## Verification results

The final standard repository cycle ran on the supported GNU/Linux host
(kernel `6.8.0-149-generic`, x86_64), with ext4 at `/tmp`, Rust
`1.100.1 (20ddd0171 2026-11-25)` and Cargo
`1.100.1 (3acc79c0c 2026-11-05)`. The ordinary concurrent harness ran with its
standard test settings and actual loopback TCP and file I/O.

| Command | Actual result |
| --- | --- |
| `cargo fmt --all` | PASS |
| `cargo fmt --all --check` | PASS |
| `cargo check --locked --all-targets` | PASS |
| `cargo test --locked` | PASS, 363 library + 7 executable + 40 runtime integration + 28 TCP integration = **438 tests**, zero failed or ignored; doc tests 0 |
| `cargo clippy --locked --all-targets -- -D warnings` | PASS |
| `cargo build --locked --release` | PASS |
| `git diff --check` | PASS |
| `cargo test --locked -- --list` and exact baseline comparison | PASS, 430 retained, eight added, zero missing or duplicate names |

The [exact inventory](m7d/test-inventory.tsv) is generated from the actual
listing and compared to the accepted M7C
[follow-up inventory](m7c/followup-test-inventory.tsv). The
[tested-source manifest](m7d/tested-source.sha256) identifies the modified
and added Rust files and unchanged Cargo manifests. Full logs, including
individual subprocess identities, reached checkpoints, SIGKILL status,
observed replies and original pair sizes/checksums, are preserved at
`/tmp/ferrite-m7d-review-evidence/`. The
[evidence hash manifest](m7d/evidence.sha256) identifies all captured logs
and final exit statuses. The two initial failing logs are also included in
this review record. The focused test group and later targeted tests used
`cargo test --locked --lib m7d -- --nocapture`,
`cargo test --locked --lib recovery_and_repair_fault_matrix -- --nocapture`
and `cargo test --locked --lib repair_revalidation_preserves_source_pairs -- --nocapture`.

## Review disposition

M7D is ready for independent engineering review. This is local verification
of an unstaged working-tree patch. Revision-specific CI and independent
acceptance remain pending. Historical M6F Busy and WouldBlock observations
retain their unresolved exact historical schedules. Real SIGKILL preserves
OS page-cache behavior; the independent offline copies cover modeled
corruption and suffix loss. Neither establishes device power-loss durability.
Coverage-guided M7C verification remains separately outstanding. No M7E work,
benchmark, readiness rehearsal or EXP-002 execution was started.

The complete review patch contains the scoped source changes, this document,
roadmap sequencing note, evidence matrix, inventory, hashes and first-failure
logs. It excludes all pre-existing untracked tooling files.
