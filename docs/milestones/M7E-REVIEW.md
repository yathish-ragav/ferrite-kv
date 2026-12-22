# M7E runtime lifecycle and supervision review

## Entry and scope

M7E entered on `m7/reliability` at
`b72171fa029ba342223c8cb7c19cbb272bd97964`, matching the configured upstream
and the independently accepted M7D checkpoint. Both tracked worktree and
index were clean. The five annotated functional tag objects and peeled
commits match the [historical identity table](../RELIABILITY.md#status-and-baseline).
The accepted actual test listing matches all 438 names in the M7D inventory.
The accepted focused log records 294 verified R9 process-crash scenarios.
The GitHub exact-commit push workflow query confirmed
[CI #72](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50812672151)
completed successfully. The accepted private M7D evidence at
`m7d-verification.b72171f/` passed its SHA-256 manifest check.

M7E implements the reviewed R11–R13 lifecycle boundaries. Existing M1–M6
contracts, functional tags, ADR-006, ADR-008, ADR-009, ENG-001 closure,
EXP-002 historical FAIL and research artifacts are preserved. M7C
coverage-guided acceptance is outstanding. Its pre-existing untracked
tooling and proposals were left untouched and no tooling was executed.

## Implementation decisions

- `src/main.rs` retains a blocking preflight join after observing shutdown,
  denies publication at cutoff, disposes the result within the existing grace
  deadline and exits 1 directly on expiry. Signal registration and existing
  configuration/security precedence remain intact. The maintenance supervisor
  catches unexpected return or unwind, signals shared shutdown and retains the
  listener cleanup result. The listener and maintenance share the original
  watch channel.
- `src/server/listener.rs` polls completion of the existing JoinSet while
  acquiring capacity, accepting and backing off, with shutdown priority.
  Unexpected task joins and semaphore closure result in service failure.
  Known transient errors retain 100 ms backoff, established invalid listener
  errors fail immediately, and the tenth unclassified error fails without
  another delay. Success resets the counter. The [reviewed platform policy](../RELIABILITY.md#m7e-listener-error-policy)
  records Tokio/Mio call paths and retry classification, including Linux's
  pending network errors. The existing public listener entry points remain
  available. The executable uses the added policy-bound supervised memory
  entry so fatal failure can signal the shared watch before joining.
  Generic legacy handlers without a stop sender are aborted and joined on
  fatal failure.
- `src/server/persistent.rs` checks already-observed stop before starting
  the owner. Service failure from the listener initiates healthy drain
  immediately; parent cleanup retains join responsibility. If both service
  and owner cleanup fail, the owner failure is returned and the service
  cause is recorded in the diagnostic. Endpoint validation, startup recovery
  barriers, and checked disposal on post-recovery bind failure retain their
  accepted order.
- `src/persistence/runtime.rs` fails closed on unexpected FIFO semaphore
  closure or a failed owner phase. Owner supervision errors signal cutoff.
  The existing 16-turn FIFO, owner, progress watchdog, absolute drain
  deadline, late-completion checks and fatal pending-work disposal are
  reused. A healthy owner finishes handed-off turns and the required
  everysec final barrier even after another essential subsystem fails.
  Protocol, storage, file format, mutation ordering and durability semantics
  retain their accepted contracts.

No dependency or CI configuration changed. No metrics, commands or M7F
implementation were introduced.

## Regression coverage

The [R11–R13 evidence matrix](m7e/evidence-matrix.md) identifies each new
test, its controlled boundary and exact oracle, retained coverage and
remaining limitations. There are 14 new default tests (nine library and
five executable). The [exact inventory](m7e/test-inventory.tsv) contains
452 unique names, all 438 accepted names retained and zero missing. All
14 new tests passed on the final source across the actual library and
executable runs. Existing test assertions are preserved.

The new tests use the existing M7D persistence stage controls, M7B process
and bounded diagnostic infrastructure, real loopback sockets, oneshot
and bounded synchronous gates, manually polled futures, Tokio's controlled
clock for backoff and preflight deadline, and the actual monotonic watchdog
completion path in two disposable subprocesses. No accepted test timeout
was increased. The full 36-tuple integrated configuration matrix remains M7G
work.

## Verification results

Verification used the supported GNU/Linux host (x86_64, kernel
`6.8.0-149-generic`), private ext4 fixture roots, real loopback, Rust
`1.100.1 (20ddd0171 2026-11-25)` and Cargo
`1.100.1 (3acc79c0c 2026-11-05)`. The standard test harness used ordinary
parallel execution.

| Command or group | Actual result |
| --- | --- |
| Focused listener tests | PASS, 15 tests |
| Focused executable tests | PASS, 11 tests at that stage |
| Focused persistent server tests | PASS, 4 tests at that stage |
| Focused persistence runtime tests | PASS, 20 tests at that stage |
| Focused early-cutoff tests, `cargo test --locked observed_shutdown_prevents -- --nocapture` | PASS, two tests |
| Focused late-completion subprocess test | PASS, one test, two children exit 1 |
| `cargo fmt --all` | PASS |
| `cargo fmt --all --check` | PASS |
| `cargo check --locked --all-targets` | PASS |
| `cargo test --locked` | **FAIL**, exit 101, library 371 passed and one failed, remaining targets skipped by Cargo |
| `cargo clippy --locked --all-targets -- -D warnings` | PASS |
| `cargo build --locked --release` | PASS |
| `git diff --check` | PASS |
| `cargo test --locked -- --list` | PASS, 372 library, 12 executable, 40 server-runtime, 28 TCP, zero doc tests |
| `cargo test --locked --test server_runtime --test tcp_connection` | PASS, 40 + 28 tests, executed once after Cargo skipped these targets |
| `cargo test --locked --bin ferrite-kv` | PASS, 12 tests, executed once after Cargo skipped this target |

Across final-source target runs, 451 tests passed and one failed. The
consolidated failure remains authoritative. There was no retry of the
failed matrix and no serial-only acceptance.

## Initial failures and retained current failure

The initial implementation check encountered Rust E0382 while trying to
move the stored result through the async listener join loop. This was
corrected by assigning only when the stored result was still successful.
A preliminary Clippy check flagged a collapsible conditional in the new
handler test; the final source uses a let-chain. Subsequent compilation
and final Clippy passed. The private evidence includes the captured
compiler excerpt and original Clippy log. Injected handler, maintenance
and owner panics in focused test diagnostics are expected and asserted.

The consolidated run failed in the retained
`persistence::owner::tests::crash::m7d_tcp_crash_matrix` before readiness
in its 75th case, after 74 completed R9 scenario result records. Case
`ferrite-owner-127594-1083-never-m7d-v1-Release`, child PID 128939, was
V1 ordinary, Never, authentication disabled, target Release. At
`crash.rs:687`, the parent received zero control message bytes and
`WouldBlock` at the original five-second absolute readiness deadline.
The child was still live. Its last captured checkpoint was
`MetadataSync` during the private recovery barrier, after Replay,
ScratchReserve, AofSync and MetadataWrite. It had yet to reach Replace,
DirectorySync or listener readiness. The parent had never connected
or issued either mutation request.

The unchanged file publication path in `owner/files.rs` emits this
checkpoint immediately before the metadata temporary descriptor's
`sync_all()`, then records progress, revalidates and installs metadata.
The unchanged Release crash control cannot pause at that recovery
checkpoint, since its mutation-specific controls require Append. The
M7E accept and handler supervision path had yet to execute. The exact
stalled operation or scheduling interval is unknown.

Available ext4 storage was approximately 15 GiB. Host I/O pressure before
the run was some avg10=1.48, avg60=4.59, avg300=2.49 and full avg10=1.27,
avg60=4.09, avg300=2.24. After the run it was some avg10=14.40,
avg60=15.05, avg300=5.88 and full avg10=13.98, avg60=14.27,
avg300=5.50. These samples are consistent with the historical M7B
environmental contention hypothesis. They do not locate the specific
failure or establish its cause. The parent killed and reaped the child
at approximately 6.295 seconds, with both diagnostic EOFs and no
truncation/read errors. The existing cleanup removed the synthetic
fixture. The final root was empty and its directory was removed.
Full output, terminal case extraction, source-path investigation and
host observations are retained privately. No new causal production
correction is justified by this result.

## Review disposition and remaining risks

The implementation and local focused evidence are complete as a review
submission. At the original review checkpoint, acceptance was blocked
by the unexplained consolidated failure. The independent-host acceptance
disposition below supersedes that initial status. Historical M6F and M7B
uncertainty remains open. Native Windows and
other Unix runtime error-classification execution was outside this supported
GNU/Linux verification. The preflight stalled-load test exercises a
deterministically gated read-only loader through a real child, with controlled
time, and does not assert real-device syscall stall duration. The listener
fault tests inject results at the actual accept poll boundary without
invalidating genuine descriptors. Shared handler and maintenance failures
verify the error returned to the executable supervisor; actual nonzero
subprocess status is independently exercised through preflight, owner
watchdog and persistent fatal-file-change cases. Whole-process scheduling
stalls require external supervision.

The [tested-source manifest](m7e/tested-source.sha256) hashes tracked Rust
source, test/benchmark fixtures, Cargo manifests and CI files. The
[verification-evidence manifest](m7e/evidence.sha256) identifies the private
logs, command statuses, inventory and investigations. The full private
package is `m7e-verification.b72171f/` under the Ferrite evidence directory,
including the complete review patch and package SHA-256 manifest. No raw
failed synthetic pair remains because the accepted harness successfully
reaped and cleaned up its child. No benchmark, qualification or EXP-002
work was performed. All M7E changes remain unstaged and uncommitted.

## Changed files

Production: `src/main.rs`, `src/server/listener.rs`,
`src/server/persistent.rs`, `src/persistence/runtime.rs`.
Tests: `src/maintenance_tests.rs`, `src/persistence/runtime/tests.rs` and
targeted additions in the listener and persistent server modules.
Documentation: architecture, persistence, reliability, roadmap and security
contracts, this review and the M7E evidence matrix, inventory and manifests.


## Independent-host functional acceptance

M7E is functionally accepted within the reviewed R11–R13 scope.

The first comparative execution was invalid because the baseline selected
candidate build artifacts. The corrected isolated comparison passed M7D
with 438 tests and failed M7E during persistence readiness. These results
and their manifests are preserved, including the original failure evidence.

The independently reviewed candidate was verified at commit
`84baba992ddddd4c823996bc355d5e9a8caff832` by
[CI #73](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50847951463).

| Target | Passed |
| --- | ---: |
| Library | 372 |
| Executable | 12 |
| Runtime integration | 40 |
| TCP integration | 28 |
| Total | 452 |

The retained M7D crash matrix passed. Formatting, compilation, Clippy,
release build and benchmark script syntax checks also passed.

The local readiness observations occurred around AOF, lock-directory and
metadata synchronization under elevated I/O pressure. Their exact cause
remains unresolved. Neither an exclusively environmental cause nor a
production defect has been established.

Independent supported-host verification is the functional acceptance basis.
This disposition does not qualify the local laptop, establish hardware
durability guarantees, close the historical intermittent observations,
or alter the EXP-002 historical FAIL.

M7C coverage-guided verification and integrated M7 acceptance remain pending.
No production code or test assertions were changed to obtain this disposition.
