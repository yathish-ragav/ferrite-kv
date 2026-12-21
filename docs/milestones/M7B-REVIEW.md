# M7B engineering review record

## Disposition

M7B implements the reviewed R2–R4 test infrastructure and investigations.
The [supported-host verification](#supported-host-verification-and-disposition)
records successful completion of the previously outstanding test schedule.
Independent engineering disposition: approve the reviewed changes for commit
and revision-specific CI. M7B was subsequently independently accepted at
`12656b4da5a19ca06202bc0e726b59692676d091`, with 421 default Rust tests and
[CI #70](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50792274598)
completed successfully at that exact revision.
The historical M6F and M7B failure observations below remain preserved,
with their exact causes unresolved.

Entry was clean on `m7/reliability` at
`90cdd44ea6428bac5f6262c0ca933874a91f7e3a`, with the configured upstream at
that commit and `origin/main` at `384f25003adcfd3dbe704e2469a9069956c682ad`.
[CI #69](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50632942264)
passed at the entry commit, with all 413 accepted names. All annotated M2–M6
functional tag objects and targets matched the [entry table](../RELIABILITY.md#status-and-baseline)
and are ancestors of HEAD. M7A is accepted with R1 satisfied.

## Implementation and regression oracles

- `owner/tests/process.rs` owns a private Unix control socket, validates the
  kernel peer PID and UID and checks case, PID, occurrence, phase and payload
  framing. It tracks actual messages and the absolute parent deadline. The
  256-byte limit includes the newline and the limit of 64 messages includes
  both directions. Readiness originates at the validated real accept loop.
  Terminal checkpoints require the child to receive the matching ACK and then
  half-close its write side. The parent sees EOF before delivering SIGKILL;
  the child remains blocked on the control channel with the existing ten-second
  fail-safe. Delivered-policy cases still require the exact TCP reply. The
  readiness/checkpoint, TCP and kill/reap budgets remain five seconds.
- `tests/support/subprocess_output.rs` concurrently drains separate stdout and
  stderr Unix streams, retaining up to 64 KiB per child stream and recording
  truncation, EOF and read errors. The executable harness keeps its original
  8 KiB assertion threshold and 15-second phase waits. Log assertions after
  exit use the drain-aware wait, including the four authentication callers.
  The non-Unix executable harness retains its existing file capture.
- `owner/tests/crash.rs` retains the three original crash test names and every
  exact rejected request, binary SET, success reply, SIGKILL, socket EOF,
  surviving record/prefix, metadata, suffix-loss, repair and replay assertion.
  The log-string synchronization is strengthened by a case-specific validated
  phase and terminal acknowledgement. TCP read/write loops use absolute phase
  budgets. `listener.rs` invokes the readiness hook only under `cfg(test)` on
  supported persistence builds.
- `owner/files.rs` adds test-only CLOEXEC assertions and optional ownership
  traces, with device, inode, FD flags, PID, test name, event and monotonic
  offset. On unexpected Busy in the original composite or crash child, it
  snapshots matching descriptors of the test process and direct children and
  relevant lock entries before cleanup. `owner/tests/memory.rs` identifies
  the mode, policy and eviction option on a failed open. Review confirmed
  directory and regular-file open flags, root trust traversal, stable lock
  file, release-last field order and acquiring-PID guard. The existing seven
  ownership regressions keep their assertions.
- `owner/tests.rs` and `runtime/tests.rs` use the owned subprocess helper for
  the independent contender and two watchdog process tests. The prior 10 s
  independent lock wait and five-second watchdog test waits remain. The
  watchdog's actual production progress and drain deadlines remain ten seconds.
  Cleanup checks kill/reap and diagnostic EOF results, reports failures, and
  retains the initial failure context on unwind.

Five new default test names are present:

| Test | Regression |
| --- | --- |
| `persistence::owner::files::tests::inherited_lock_real_child_retention_and_death` | Both formats, intentional safe stdin FD transfer, foreign PID checked close/drop, immediate Busy while live, immediate independent acquisition after disposal while the child retains the description, and actual death while the parent retains the description. Busy persists after death until the surviving reference closes. |
| `persistence::owner::tests::crash::inherited_lock_overlap_with_crash_child` | Both formats, real crash child with intentionally retained independent owner's lock FD, verified inode/device, immediate reopen after close before SIGKILL, exact original AOF prefix and synchronized boundary, recovered values. |
| `persistence::owner::tests::process::synthetic_control_protocol_and_cleanup` | Success, fragmented, wrong case/PID/occurrence/phase, malformed, duplicate, oversized, missing, premature/partial EOF, explicit exit, terminal ACK consumed vs unread, stalled and panicking parent, concurrent output truncation and checked SIGKILL/reap. |
| `persistence::owner::tests::process::control_caps_and_cleanup_failure_are_reported` | Message-count cap and diagnostic cleanup timeout with a deliberately held writer. |
| `runtime_exit_wait_drains_diagnostics_before_returning` | Actual subprocess reaped while the diagnostic writer is still live; require complete final bytes and both EOFs through the drain-aware wait. |

The final inventory is 345 library, seven executable, 39 runtime integration
and 27 TCP integration tests (418 total). The sorted name comparison against
M6F's manifest-verified 413 names found zero missing names and five additions.
The exact inventory and comparison are retained privately. Production ownership,
recovery, command, listener and watchdog semantics stay the same. No dependencies
or CI configuration changed.

## Investigations and observed failures

The original M6F `first-final-rust-tests.log`, corrective red/green logs and
ownership patch, and `rust-tests.log` with the later WouldBlock, were copied
byte-for-byte after verification of both original manifests, corrective manifest,
corrective-host manifest and compatibility manifest. Three isolated original
Busy-test invocations and three isolated original composite-crash invocations
passed on the exact entry source, under supported host ext4 and real TCP.

The following fixed schedules were prospectively recorded in `plan.txt`.
All focused tests used the ordinary parallel harness. The Busy group included
all `inherited_lock` regressions and the original composite recovery test. The
crash group included all four crash tests, including the controlled both-format
overlap, and the existing composite FIFO saturation test. The host runner used
private disposable ext4 directories and owned process groups, bounded groups
at ten minutes and full suites at five minutes, and checked for remaining
processes and fixtures. It recorded actual commands, elapsed times and exit
codes. No Busy or WouldBlock result was retried.

| Run | Outcome |
| --- | --- |
| Initial controlled harness, ownership and three original crash tests | Passed on initial harness revision. |
| First combined controlled run | 10 passed, two crash tests failed after exact checkpoints and SIGKILL because the dedicated socket reset during cleanup while the terminal ACK could still be unread. First failure preserved. |
| Corrected combined controlled run | 12 passed after requiring ACK consumption and write-half-close within the same checkpoint deadline. Synthetic unread-ACK and successful terminal handshake added. |
| Busy focused ordinary-parallel invocations | 20/20 passed, ten tests per invocation. No unexpected Busy. |
| WouldBlock focused ordinary-parallel invocations | 19/20 passed, five tests per passing invocation. Invocation 7 remains a failure. The other 13 predetermined invocations ran within the original group cap after bounded diagnostic comparisons. No crash-control WouldBlock recurrence. |
| First normal concurrent full attempt | 345 library and seven executable passed. Runtime integration 37 passed, one failed at exact shutdown-complete log assertion. TCP integration did not run. |
| Auth/drain correction verification | Two synthetic library harness tests and three runtime regressions passed. The four direct process waits now use the same drain-aware wait before existing exit, log and redaction assertions. |
| First post-correction normal concurrent full attempt | 344 library passed, one failed. Subsequent targets and remaining two full invocations were stopped for independent review. |

The first full-suite harness failure showed the direct wait returned while the
log capture still had `eof=false`. The newly added runtime wait regression makes
this distinction deterministic with a reaped process and a live writer. The
first combined controlled failure and first full failure both have retained
logs and corrective patches or source revisions. Neither changes production
semantics.

Two new current startup failures remain unexplained:

1. Focused crash invocation 7 failed in
   `composite_fifo_saturation_cancellation_and_shutdown_across_durability_policies`
   at the existing five-second `receive` readiness wait, before queue saturation
   or a crash child launch. The test process exited with status 1 after the
   watchdog boundary. Five retained fixture directories contained just their
   initial 24-byte AOF prologues, 52-byte metadata and zero-byte lock files;
   the sixth directory was empty. The process group was gone. The synthetic
   files were copied and verified before removing the owned temporary root.
   One isolated queue test and one controlled original five-test overlap with
   filtered `strace` of flock, fsync, fdatasync and renameat2 both passed. The
   longest recorded traced syscall was about 42 ms. They did not reproduce
   the failed schedule.
2. First post-correction full attempt failed in
   `paused_mutation_excludes_followers_and_preserves_admission_order_on_drain`
   at its existing five-second `receive` readiness wait before the mutation.
   The process group and fixture-root checks found no leftovers. One isolated
   syscall-traced diagnostic passed, with the longest traced call about 42 ms.

The host was at 95% filesystem use and exhibited elevated I/O pressure in
passive observations immediately following the two failures. The observations
are consistent with an I/O stall during initialization or a scheduling delay,
but do not establish the blocked syscall or exclude an implementation fault.
There was no captured causal retaining FD or failed unlock in either failure,
and neither was a crash control-reader timeout. Tracing changes scheduling;
passing diagnostic traces do not establish the cause of the failed schedules.
The two historical M6F schedules and the two new readiness schedules require
explicit independent disposition. No production defect has been demonstrated
with a causal reproducer. Corrective persistence/runtime scope, if needed,
requires independent review. No timeout was extended to obtain a passing run.

## Final verification

| Required command | Actual result |
| --- | --- |
| `cargo fmt --all` | Passed |
| `cargo fmt --all --check` | Passed |
| `cargo check --locked --all-targets` | Passed |
| `cargo test --locked` | Failed on both normal concurrent attempts as recorded above. The three passing post-correction full suites are outstanding. |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo build --locked --release` | Passed |
| `git diff --check` | Passed (including separate checks for new files) |

The supported host was GNU/Linux x86-64, kernel 6.8.0-149-generic, GNU ext4
on `/dev/nvme0n1p5`, 16 logical CPUs, Rust 1.100.1, Cargo 1.100.1. No trusted
filesystem checks were relaxed. The full suite ran normally concurrently;
focused tests were not made serial to suppress scheduling failures. Test-only
instrumentation and concurrent draining do affect timing, particularly during
the syscall-traced comparisons. Absolute deadlines limit test waits, while
arbitrary kernel stalls can prevent a timely physical exit. Descriptor
snapshots are bounded to direct test children and a limited set of descriptors;
missing or truncated evidence cannot demonstrate ownership causality. Control
socket paths must fit the supported Unix pathname limit. The harness changes
need independent review for behavior on exceptional cleanup failures. A
successful release build is not a deployment or hardware durability result.

The evidence package is private at
`~/Developer/ferrite-evidence/m7b-review.90cdd44/`. It includes original logs,
source patches per tested revision, the exact inventory, historical manifest
checks, scripts, command and outcome logs, all first failures, copied synthetic
fixtures, filtered syscall traces, host/resource observations and SHA-256
manifests. The corrected release executable SHA-256 is
`20fccd88b7800984b610891955bb8dbf939a38002a7841fced220e37345bee68`.
Cargo.lock SHA-256 remains
`19deea3a46a2ace17fd82f5bc0e2b78f2042fa7a19a559b6008880a5195be830`.
The complete unstaged review patch includes new files. No commit, push, merge,
tag, benchmark, readiness rehearsal, host qualification or EXP-002 primary
execution/reporting occurred. ADR-006, ADR-008, ENG-001 closure, functional
tags and EXP-002 historical FAIL and frozen artifacts remain in force.

## Corrective verification (independent M7B review follow-up)

**Historical disposition at the end of this attempt: acceptance remained blocked.** The corrected harness and the
new readiness diagnostics passed their focused regressions. A subsequent
controlled crash group stopped at an unexplained child-readiness failure.
The remaining repeated investigation groups and three normal concurrent full
suites are outstanding. No production defect has been causally reproduced.

### Entry and preservation

The branch and HEAD were `m7/reliability` and
`90cdd44ea6428bac5f6262c0ca933874a91f7e3a`, with an empty index. The complete
working-tree patch (including all three untracked files) was regenerated and
compared byte-for-byte with the independently reviewed patch. Both the original
private and temporary evidence manifests verified. The reviewed patch SHA-256
was `9dcef60ba08943c81800b1075d9572e40de08f1873bce97a007282e6baaac7ad`.
Original evidence, including all first failures and fixture hashes, remains
intact. The earlier sections of this record describe the original M7B review.

The exact original `crash-07.log` and `final-full-1.log` identify the FIFO
saturation test and paused-mutation test failures at their five-second
readiness waits, respectively. Comparison with accepted HEAD shows the same
readiness waits and loops, at original lines 831 and 416. The reviewed M7B
changes in that test module affected only the subprocess watchdog harnesses.
The earlier FIFO fixture inventory and passing traced comparisons establish
neither the failed initialization stage nor an ownership fault.

### Corrections and deterministic regressions

- `owner/tests/process.rs` starts both diagnostic drains before spawning the
  child. After a successful spawn the complete `Process` owns the child,
  streams, control socket and fixture leases. A fixture remains alive if its
  parent handle is dropped early. A lease preserves its directory when cleanup
  fails or unwinds before successful reap and drain. The existing cleanup
  error is reported; directory removal errors are also reported without a
  second panic during unwinding. The executable test process similarly retains
  its associated database fixture and preserves it on exceptional cleanup.
- The lock diagnostic uses bounded reads of `/proc/locks` (64 KiB) and per-task
  children and matching descriptor info (4 KiB each). Enumeration is capped at
  256 tasks, 128 PIDs and 1,024 descriptors per PID, with at most 32 matching
  descriptors and 32 matching lock records reported. Partial records are
  discarded, device major/minor values and inode are matched numerically, and
  read failures, races and caps indicate incomplete evidence. Procfs snapshots
  remain non-atomic and are diagnostic only.
- The existing runtime exit/drain regression holds its final writer until the
  drain-aware finish actually starts. The test has already observed a real
  child's successful exit. The writer's final bytes and EOF can only occur
  when the finish path is entered, independent of drain-worker scheduling.
  The host status-only red run failed at the exact expected empty-output
  assertion, with `eof=false`. Restoring the drain-aware wait passed the final
  green run. An earlier sandbox red attempt hit the same assertion and then
  encountered EPERM writing the Unix stream during cleanup. That log is
  retained. Callback errors now propagate as I/O results through cleanup.
- The two affected runtime tests attach a per-case trace before blocking pool
  submission. The trace records format, policy, shard count, mutation boundary
  and fixture path, and uses atomic owner and supervisor outcomes and a packed
  stage snapshot. Directory traversal, lock acquisition and validation, file
  and directory syncs, initialization, replay, recovery revalidation and
  barrier, fixture preparation, readiness publication and close have bounded
  stage markers. No diagnostic file is written by these hooks. On failure the
  test captures and reports the original timeout and active stage before
  dropping the readiness receiver or requesting queue cutoff, preserves the
  fixture, then observes bounded cleanup and records the termination result.
  Failure output bypasses test capture so a process-exiting watchdog cannot
  silently suppress it. Watchdog, queue and persistence ordering are unchanged.

The exact final inventory contains 421 names (348 library, seven executable,
39 runtime and 27 TCP). All 418 reviewed names remain, with three additions.

| Added regression | Verified behavior |
| --- | --- |
| `persistence::owner::files::tests::lock_snapshot_caps_reads_and_matches_device_and_inode` | Read limit and partial-record removal, exact Linux device major/minor and inode matching. |
| `persistence::owner::tests::process::fixture_lease_survives_parent_drop_and_preserves_failed_cleanup` | Real live child retains the fixture after parent handle drop. Successful reap and drain remove owned fixtures. An injected held control peer causes reported exceptional cleanup and preserves both fixtures after confirmed reap. The test removes only its accounted-for synthetic failure fixtures. |
| `persistence::runtime::tests::readiness_timeout_captures_blocked_recovery_barrier_before_cancellation` | The actual recovery sync checkpoint is held by a bounded channel handshake. A zero-budget diagnostic observation while the gate is closed captures `ScratchReserve` as last completed, `AofSync` as active and both threads running. Controlled cutoff and release then join successfully, with the original snapshot retained. The ordinary readiness budget remains five seconds. |

The first focused run passed six tests including both historical readiness
cases and the injected diagnostic test. Its new fixture lease test failed
because it tried SIGKILL after an ordinary ready ACK without proving the
child had consumed it. The exact `ECONNRESET` during cleanup is the known
terminal ACK hazard. The child was reaped, both directories were preserved,
and the process group was absent. This failure and the preserved fixture
metadata are recorded separately. The corrective test now uses the existing
terminal write-half-close handshake before kill and explicitly introduces a
new held control peer for the negative cleanup case. The final focused run
passed all seven library tests and all three runtime regressions.

### Host feasibility and new failure

Before executing the host schedule, the actual root was a private mode-0700
synthetic directory under root-owned `/tmp` on `/dev/nvme0n1p5`, ext4, device
66309, mounted at `/` with `rw,relatime,errors=remount-ro`. Available bytes were
7,031,451,648 (about 6.55 GiB), 7,143,604 inodes free and 95% utilization. The
existing incremental target occupied about 3 GiB. Given the bounded synthetic
fixtures, existing build and low initial short-window pressure, the available
space was judged sufficient to attempt the predetermined schedule. This was a
feasibility judgment, not EXP-002 qualification. The initial I/O PSI was
`some avg10=0.07 avg60=2.87 avg300=1.73` and `full avg10=0.06 avg60=2.52
avg300=1.54`. The sandbox did not expose the required trusted host root
ownership and denied a Unix stream write; real host verification used the
supported ext4 and real loopback environment without relaxing path checks.

The final controlled group (ordinary parallel, 12 tests) passed 11 and failed
`persistence::owner::tests::crash::tcp_crash_boundaries_replay_only_complete_mutations`.
Case `ferrite-owner-100897-102-never-delivered` (V1, Never, delivered target),
child PID 101130, timed out at `crash.rs:127:53` waiting for readiness, before
TCP connection or the rejected or controlled mutation request. The parent
validated the control peer, then received zero message bytes and observed
`WouldBlock` at the absolute readiness deadline with a live child. The last
captured child checkpoint was `MetadataSync` during recovery metadata
publication, after Replay, ScratchReserve, AofSync and MetadataWrite. The
child had not reported Replace, DirectorySync or the listener accept-loop
readiness handshake. The parent delivered SIGKILL and reaped it at about
5.68 seconds, with both diagnostic EOFs, no truncation or read errors, and the
process group and owned fixture root empty. Normal cleanup removed that
reaped child's fixture. The exact output is retained.

At failure, the actual root had 7,025,049,600 bytes and 7,143,563 free inodes
remaining. I/O pressure had increased to `some avg10=28.01 avg60=8.88
avg300=4.31`, `full avg10=26.60 avg60=8.24 avg300=3.87`. The last checkpoint
precedes the metadata sync operation and cannot identify the precise blocked
syscall or scheduling interval. The measurements remain consistent with an
I/O or scheduling stall, and the cause remains unresolved. This is a new
current readiness failure, distinct from the original two owner-ready failures
and the earlier M6F composite crash read timeout. The prospectively recorded
stop condition was applied, with no retries, timeout changes or serial-only
acceptance. The failure blocks acceptance independent of the passing focused
runs. No new production correction is proposed without a causal reproducer
and independent architectural review.

### Corrective verification outcomes

| Command or scheduled group | Observed result |
| --- | --- |
| `cargo fmt --all` | Passed on final corrected source |
| `cargo fmt --all --check` | Passed |
| `cargo check --locked --all-targets` | Passed |
| `cargo test --locked -- --list` | Passed, 421 names, zero missing |
| Status-only red regression on real host | Expected failure, exit 101, exact empty-output assertion |
| Final focused library corrective group | 7 passed, 0 failed |
| Final focused runtime green group | 3 passed, 0 failed |
| Final controlled crash/ownership group | 11 passed, 1 failed, exit 101 |
| Subsequent 20 Busy and 20 crash group invocations | Not executed after current unexplained failure |
| Three ordinary `cargo test --locked` full suites | Not executed after current unexplained failure |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo build --locked --release` | Passed |
| `git diff --check` | Passed |

The final tested-source patch SHA-256, before this review-record update, is
`71e36b2a36a98ec12915e59ac12a92721ea02fddfc175fbc90f2f08f12e51885`.
The final release executable SHA-256 is
`c30751a3757767d4a3f510a66d9917977250d3e320558c49ae29ee5926f49609`.
Cargo.lock remains at
`19deea3a46a2ace17fd82f5bc0e2b78f2042fa7a19a559b6008880a5195be830`.
The separate corrective evidence package contains the exact reviewed, corrective
and complete final patches, source and test inventories, actual commands,
results and failure logs, host measurements, preserved fixture metadata,
and checked SHA-256 manifests. The package is named
`m7b-corrective.90cdd44` under the private Ferrite evidence directory, with a
working copy in `/tmp/ferrite-m7b-corrective-90cdd44/`. The new fixture failure
root remains at `/tmp/fkv-m7b-c.mwupz6a1/`. All previous evidence and manifests
are preserved. No dependencies, CI, ADR-006, ADR-008, ENG-001 closure, M2–M6
baselines, EXP-002 historical FAIL, benchmark or qualification artifacts were
changed. Changes remain unstaged and uncommitted pending independent review.


## Supported-host verification and disposition

The same reviewed implementation was verified after reclaiming disk capacity
and stopping unrelated database and container workloads. Available storage
increased from approximately 6.6 GB to 16 GB. The host remained on supported
ext4. No production code, test timeout, assertions or concurrency settings
were changed for this verification.

| Verification | Result |
| --- | --- |
| Reviewed working-tree identity | PASS |
| Test inventory | 421 names, zero missing from 418 |
| Focused runtime regressions | PASS |
| Focused corrective regressions | PASS |
| Controlled ownership and crash group | PASS |
| Busy investigation | 20/20 invocations passed |
| Crash investigation | 20/20 invocations passed |
| Ordinary concurrent full suites | 3/3, 421 tests each |
| Clippy, locked release build, whitespace | PASS |
| Owned process-group and fixture cleanup | PASS |
| Evidence manifest | PASS |

All 50 scheduled commands exited successfully. No subsequent retry was
needed on the improved host. The historical failure observations remain
part of the record, including the metadata synchronization checkpoint
and contemporaneous I/O pressure.

These results strengthen the environmental contention hypothesis but do
not establish the exact cause of any historical failure or exclude future
recurrence. No additional production correction is justified by the
available causal evidence.

Private evidence: `m7b-host.aYMrfjhA`.

Tested-source patch SHA-256:
`5082527aef40eb281b1e551b13fd23f8916ddf0a766d1166a1df5a2429f4e90a`.

Evidence manifest SHA-256:
`6ffbb8f42519c75616b7a61953b575057fa1f39b6048aec077a5e6669b36241d`.

Disposition: the local M7B verification gate was satisfied and the reviewed
increment received revision-specific green CI #70. M7B is accepted by
independent engineering review. Historical diagnostic uncertainty remains
tracked for integrated M7 verification. M7C received separate authorization.

No EXP-002 qualification, performance result, production-readiness
claim or hardware durability guarantee follows from this campaign.
