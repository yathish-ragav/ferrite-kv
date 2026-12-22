# Reliability and observability

## Status and baseline

M7A's architectural contract received independent review and was accepted
at `90cdd44ea6428bac5f6262c0ca933874a91f7e3a` on `m7/reliability`.
[CI #69](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50632942264)
completed successfully on that exact push. The Rust checks job log confirms
the checkout, disposable ext4 mount and all 413 default tests (341 library,
seven executable, 38 runtime integration and 27 TCP integration) passed.
M7B entered with a clean working tree and index, the configured upstream
`origin/m7/reliability` at the same commit, and unchanged `origin/main` and
five functional tag objects and peeled ancestor commits listed below.
Implementation requirements remain individually gated and require independent
review. Existing behavior is identified explicitly. [ADR-009](adr/009-reliability-and-observability.md)
records the architectural decision and [the roadmap](ROADMAP.md#m7-reliability-gates)
sets the implementation sequence and deterministic acceptance matrix.

M7A entered on `m7/reliability` with a clean index and working tree, remote
`https://github.com/yathish-ragav/ferrite-kv.git`, and HEAD and local
`origin/main` both at `384f25003adcfd3dbe704e2469a9069956c682ad`.
The GitHub exact-commit push-run query returned
[CI #68](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50629131646)
completed successfully, including the Rust checks job and all its steps. Its
job log confirms checkout of the exact `origin/main` commit, a disposable ext4
mount, and 341 library, seven executable, 38 runtime integration and 27 TCP
integration tests with zero failures or ignored tests.
The [M6 functional baseline](milestones/M6-ACCEPTANCE.md) is the ancestor
`89883ad1078beccf5d47a49a334bb5b6cb4e186d`. Its exact-commit GitHub push CI
[#65](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50627831826) also
returned completed/success. The accepted inventory has 341 library, seven
executable, 38 runtime integration and 27 TCP integration tests (413 total).
M7A reads the accepted evidence without re-executing the Rust suites.

All five annotated functional tags peel to ancestors of the entry HEAD.
Preserve both tag objects and their targets.

| Tag | Tag object | Functional commit |
| --- | --- | --- |
| `m2-functional-baseline` | `c6b87ac3174a25cb0c3472dee6dfd4ee62242211` | `0e6d5e2806be757d7288cc1ae6f7df31086f86d7` |
| `m3-functional-baseline` | `b9db412284a24d84009801904feba6d80e1fa726` | `7a0fafbaf546cdca7d5f881565f1068166f464aa` |
| `m4-functional-baseline` | `aec3cfcfd20166082b8992f78a60099c71e0ff7f` | `4f33febbbb1bde732079d49848c3adeb872bc8f4` |
| `m5-functional-baseline` | `b012343bf5ae1e2662f122a9eab880179c7ad212` | `4a3c151dfcdab0a197749800f52c2138bb9acdf6` |
| `m6-functional-baseline` | `94200d3901c8a5bd6c6864a7bf6677ffd7930190` | `89883ad1078beccf5d47a49a334bb5b6cb4e186d` |

The [M2](milestones/M2-ACCEPTANCE.md), [M3](milestones/M3-ACCEPTANCE.md),
[M4](milestones/M4-ACCEPTANCE.md), [M5](milestones/M5-ACCEPTANCE.md) and M6
records remain the historical functional evidence. ENG-001 remains closed
within [ADR-006](adr/006-persistence-ordering.md). EXP-002 maintains its
historical FAIL, frozen artifacts, disabled primary execution/reporting and
[outstanding host qualification](ROADMAP.md#exp-002-research-obligation).
M7 covers correctness, boundedness, detection and recoverability within the
single-node v1 scope. Availability under arbitrary scheduler stalls, device
power-loss behavior, comprehensive fuzz coverage and production readiness
require additional evidence. M7A and M7B authorize no execution of benchmarks,
readiness rehearsals or experimental campaigns.

## Implementation examination

The following mechanisms already exist. Extend coverage and fix demonstrated
gaps at their original boundary, reusing current tests and interfaces.

| Boundary | Implemented mechanism and existing evidence | Remaining M7 work |
| --- | --- | --- |
| RESP2 | [Decoder](../src/protocol/decoder.rs) retains cursor/state for incomplete frames, checks header, bulk, argument and total frame limits, resets after exactly one frame. [Encoder](../src/protocol/encoder.rs) validates lines and nested arrays and appends transactionally. Inline tests cover binary bytes, every boundary of one request, invalid lengths/terminators and response limits. [TCP tests](../tests/tcp_connection.rs) cover maximum frames, malformed suffix, partial reads/writes and backpressure. | Generated adversarial streams and mixed fragmentation schedules with independent oracles, long fragmented headers and repeated incomplete calls, resource and corpus bounds, reproducible fuzzing and coverage review. |
| Listener and session | [Listener](../src/server/listener.rs) acquires a permit before accept, uses JoinSet, checks the endpoint, backs off accept errors and closes listener before draining tasks. [Connection](../src/server/connection.rs) owns its buffers, checks a biased shutdown watch, yields every 32 responses and separates idle, assembly and write deadlines. [Authentication](../src/server/authentication.rs) enforces pending limits and deadlines, login after complete write, and static replies. Tests verify interrupted login, permit reuse and shutdown precedence. | M7E polls completed joins during capacity acquisition, accept and backoff, and propagates exceptional joins as service failures. Ordinary handler return is `()`, with connection-local I/O and protocol failures. M7F retains the separate exit-reason and metrics work. |
| Commands and shared storage | [Command executor](../src/command/executor.rs), [Store](../src/storage/mod.rs), [adversarial tests](../src/storage/tests/adversarial.rs) and [concurrency checker](../src/storage/tests/concurrency/checker.rs) exercise typed validation, shard-order locking, accounting admission recheck, cancellation, atomic multi-key operations and binary ownership. [ADR-001](adr/001-command-boundaries.md), [ADR-002](adr/002-binary-ownership.md), [ADR-003](adr/003-shared-storage.md), [ADR-004](adr/004-command-atomicity.md) and [ADR-005](adr/005-storage-admission.md) constrain changes. | Verify faults and metrics at the actual transition, including cancellation after preparation and after commit, with no additional store query or lock order. |
| Expiration | [Clock](../src/storage/clock.rs) and [maintenance](../src/storage/maintenance.rs) implement a protected floor, unavailable-clock behavior, strict expiry comparison and bounded try-lock work (up to eight shards, four candidates each). Rejected attempts already count toward work. [Expiration tests](../src/storage/tests/expiration.rs) and [adversarial expiry](../src/storage/tests/adversarial/expiration.rs) cover equality, rollback, missing time, contention and index/accounting. | Convey coalesced clock failures and completed maintenance work. Verify no new clock reads, no stale-index removals or metrics-driven reclamation. Bounded visits provide no unconditional reclamation-latency guarantee. |
| Eviction | [Eviction planner](../src/storage/eviction.rs), [composite plan](../src/storage/exclusive/composite.rs), [eviction tests](../src/storage/tests/eviction.rs) and [model](../src/storage/exclusive/tests/model.rs) verify bounded local sampled LRU, preflight capacity, atomic accounting and explicit durable victims. Wide accounting uses `P + 256R`, with legacy limits retained. | Track committed live removals separately from expired cleanup and rejected pressure. Exercise faults around composite application and observe without consuming sampling draws, changing recency, or publishing partial state. |
| AOF and recovery | [Owner](../src/persistence/owner.rs), [file operations](../src/persistence/owner/files.rs), [repair](../src/persistence/owner/repair.rs), [codec](../src/persistence/format.rs) and [replay](../src/storage/exclusive/recovery.rs) implement formats 1 and 2, protected floor, checked prefix, explicit repair, scratch reservation, full append/application ordering and checked close. [Owner tests](../src/persistence/owner/tests.rs), [memory cases](../src/persistence/owner/tests/memory.rs), [repair cases](../src/persistence/owner/tests/repair.rs) and [process checks](../src/persistence/owner/tests/crash.rs) exercise write, metadata, repair and crash faults. | Broaden integrated boundary coverage only where missing. Preserve distinction between accepted, applied, synchronized, released and delivered. Investigate retained Busy and WouldBlock independently. |
| Supervision | [Runtime queue](../src/persistence/runtime.rs) owns FIFO permits through completion/disposal, coordinates cutoff and stop, schedules due barrier and maintenance ahead of new turns and supervises a scoped blocking owner. [Persistent server](../src/server/persistent.rs) binds after one-shot recovery and preflight. [Runtime tests](../src/persistence/runtime/tests.rs) cover reserved permits, abandoned work, sender loss, panic, stalled recovery/drain and final sync failure. [Executable](../src/main.rs) registers signals before startup and supervises in-memory maintenance. | M7E signals shared shutdown on unexpected maintenance or listener failure, retains blocking preflight ownership, and stops listener admission on exceptional joins or exhausted accept-error budget. The existing independent owner watchdog and FIFO remain authoritative. Owner-health diagnostics and metrics remain separately gated. |
| Security/metadata | [Metadata](../src/command/metadata.rs) serves fixed INFO/COMMAND/CONFIG GET only after the single per-socket gate. [Authentication/runtime tests](../tests/server_runtime/authentication.rs) cover both entry paths, no pre-auth executor/FIFO effects, endpoints, exact metadata and secret redaction. | An authorized, fixed-cardinality process snapshot is missing. Add one explicitly reviewed selector. Verify zero storage/FIFO/clock effects, unchanged existing replies, bounded output, failure isolation and privacy. |
| Test infrastructure | [CI](../.github/workflows/ci.yml) creates a disposable ext4 mount and runs the full locked suite normally in parallel. [Executable harness](../tests/server_runtime.rs) sanitizes overrides and redirects logs. The crash harness uses a UnixStream for stdout with a five-second read timeout and a 16-line cap. M6F added seven ownership lifecycle regressions. | Crash readiness and checkpoint currently share human-formatted output. Capture exact phase, child state, deadline and output budget failures separately. Use deterministic handshake, absolute deadlines, isolated artifacts and checked cleanup. Normal concurrent failures remain failures. |

## Malformed input and parser verification

### Deterministic coverage

Keep the [RESP2 subset](PROTOCOL.md#accepted-request-format) and
[session limits](SECURITY.md#framing-and-pre-authentication-limits). The normal
request budget is 64 arguments, 1 MiB individual bulk, 2 MiB frame and 32-byte
headers. Pending mode reduces frame and bulk to 4096 and 1024 bytes. The
network caller caps its input and processes at most one decoded request before
writing its response. Decoder library callers own their input allocation.

Use table-driven fixtures at limit−1, limit and limit+1, including combinations
where header and terminator bytes cause the frame limit to bind before payload
limits. Generate valid arrays, zero/empty values, binary bytes including CR/LF,
NUL and non-UTF-8, leading zeros accepted by the unsigned decimal grammar, signs, long
decimal and overflow, unsupported types, malformed CRLF, truncated headers and
payloads, and malformed prefix/valid suffix. Separate structural empty arrays
from command arity rejection. Test pending AUTH success, bad credentials,
three-failure/eight-denial cutoffs and the absolute login deadline, including
coalesced valid/malformed suffix at successful-login transition.

A generated default test must use a documented fixed seed and portable explicit
PRNG algorithm. Recommend xorshift64 with successive XOR shifts left 13,
right 7 and left 17 on unsigned 64-bit state, fixed initial states
`0x9e3779b97f4a7c15` (decoder) and `0xd1b54a32d192ed03` (encoder), and
10,000 small cases per target (alternate normal and pending decoder limits,
5000 each), each with at most 4096 generated input bytes (or response nodes
bounded to 128 and depth at most 10), at most 64 fragments per stream, including one-byte and complete
feeds for dedicated fixtures. Large boundary fixtures are separate and bounded
by two maximum frames plus one byte. Persist case index, seed, generator
version, limits, chunk sizes, expected and observed classification on failure.
Use fixed arrays of edge cases in addition to generation. Include invalid limit
constructors (zero limits and decoder header below four) and bounded small
custom valid limits. Do not let arbitrary fuzzed limit fields request huge
allocations. Compare one-shot, byte-fragmented and mixed-fragment execution
using independent small reference parsing/encoding logic in tests, checked against golden wire examples. Do not
assume response types are a request grammar. Treat an incomplete frame filling
the caller limit as a terminal network error. A decoder alone may need more
bytes for an incomplete prefix, while the network caller must stop at its cap.

Invariants at every step:

- Success consumes one complete prefix only and returns independently valid
  byte strings, in order. Suffix bytes are exact and subsequent complete frames
  decode identically regardless of fragmentation. Incomplete results retain
  original input bytes and do not emit commands. Repeated no-growth polls
  stabilize, including CRLF split at either byte.
- Check limits before allocation or waiting for declared oversized payloads.
  Instrument test work/allocation bounds (including retained argument data and
  backing capacity, not just length) and inspect checked arithmetic. For legal
  caller patterns, payload work is bounded by supplied bytes plus frame/argument
  work. Bounded header rescans are permitted within 32 bytes. Do not infer a
  linear-time guarantee from a single runtime measurement.
- A terminal decoder error ends that session. No resynchronization, execution
  of the suffix, reflected input, panic or unbounded allocation. Competing
  malformed-input violations may produce different terminal diagnostics
  depending on supplied bytes; the terminal session classification and
  complete-prefix effects are invariant. Prior fully
  executed requests retain their effects. Command validation errors continue on
  the same connection. EOF on partial input discards that incomplete request.
- Encoder output is exact RESP2 with byte lengths, signed integer extrema,
  null vs empty bulk, bounded arrays and nesting. Preexisting output is intact
  on every failure, including late invalid nested values. Success appends one
  response, never exceeds the per-response cap (2 MiB), and never uses raw
  line CR/LF. Validate with a bounded independent response parser and compare
  golden vectors at 1024 elements and depth eight and adjacent limits.
- Real TCP fixtures cover terminal close, timeout category, binary preservation,
  pipeline order, pending-to-normal decoder switch, valid following request
  after command error, permit reuse and competing authorized client progress.
  Use manual/paused clocks or gated I/O for time edges and real sockets for
  integration. No new error responses or weaker authentication checks.

### Coverage-guided campaign and corpus

Recommend a development-only `cargo-fuzz`/libFuzzer harness after reviewing
its required toolchain, dependencies, license, lockfile and supported host.
Keep tooling isolated from the production crate's locked dependency graph and
release binary, and do not add public parser APIs just for fuzzing. If the
reviewed tool is unavailable, record the blocker and run the deterministic
suite. Leave the coverage-guided gate outstanding for a supported host.

Use two targets, decoder streaming (input includes bounded fragmentation and
limit selection) and structured encoder (bytes generate bounded response
values and preexisting output). Apply the same invariants as above. Seed
minimal valid/invalid wire examples and previously accepted boundaries,
including malformed numbers, terminator errors, binary payload and multiple
frames. A fixed generator and corpus version belong in the test tree, using
synthetic data only. Recommend a small reviewed corpus under
`tests/fixtures/resp2-corpus/` with a manifest of expected class, bytes hash,
limits and schedule. Seed replay reads that manifest in the default suite.
Keep the coverage-guided harness and its generated work corpus separate. For each target per campaign propose one worker, max
input 64 KiB, max 100,000 executions or 60 seconds (first bound reached),
per-input timeout two seconds, RSS limit 512 MiB, and outer process deadline
90 seconds. Enforce a 64 MiB / 4096-file working-corpus and artifact cap per
target, stopping with an explicit incomplete result if exceeded. Large wire
limits are covered deterministically outside the fuzz input cap. Review any
budget change prospectively. Time-limited coverage-guided discovery is not
deterministic despite a supplied seed. Report actual executions and elapsed
time, seed, exact command/options, instrumented target, corpus hashes,
coverage statistics where available, platform and toolchain. Use explicit campaign seed 1 for the initial reviewed run. No percentage
of all possible malformed inputs is asserted.

Retain original crash/timeout inputs and reproduction command before minimizing
on a separate copy. Deduplicate by causal defect, retain different boundaries
when their invariants differ, and keep a compact reviewed seed corpus. Commit
only synthetic, minimized regression bytes plus an ordinary deterministic
assertion and provenance. Reproduce the exact byte sequence and chunk schedule
without fuzz tooling. No production traffic, secret, AOF or user payload enters
the corpus. Raw working corpora and crash artifacts remain private and bounded.
The default test suite and deterministic seed replay gate every increment.
Coverage-guided runs are separately reported and required for M7 integrated
acceptance, with prospective separate CI tooling approval if needed. A timeout,
OOM or panic is a finding to investigate, including possible harness defects.

## Fault injection, crashes and recovery

The [persistence ordering](PERSISTENCE.md#one-mutation-turn),
[durability table](PERSISTENCE.md#durability-policies),
[offline repair](PERSISTENCE.md#offline-repair-procedure) and
[format-2 contract](MEMORY.md#format-2-and-recovery) govern all outcomes.
Preserve validation → decision → append → apply → policy-qualified release,
with floor publication at the required earlier boundary. A connection reply
can disappear after any stage. A failed client cannot infer whether its
mutation took effect. Preserve the one-owner rule and exact historical
victims, even with changed restart routing, time, ceiling or policy.

| Evidence class | Method | Supported inference |
| --- | --- | --- |
| Injected rejection or I/O fault | Existing private `Stage`, `point`, scripted writes and clock overrides, scoped to an individual test/worker | Control-flow, validation, ordering, resource disposal and failure handling at the identified boundary. |
| Injected panic/unwind or cancellation | Test-only hook, gated future, join inspection, caller drop | Unwind/drop contracts, queued work disposal or retained obligation. Fatal state remains excluded. |
| Actual process termination | Parent-driven child process on supported GNU/Linux and ext4, real loopback TCP, explicit checkpoint and verified SIGKILL exit status | Process died without checked close. Surviving bytes reflect this OS/filesystem execution, including page cache. |
| Offline corruption or suffix loss | Clone a captured pair into isolated fixtures, then deterministically alter a named byte range or truncate to a record boundary | Replay acceptance/refusal and repair contract under that modeled damage. Original image remains preserved. |
| Power interruption/device loss | Separate qualified hardware, power/cache/filesystem methodology and approval | Outside M7. No simulated write failure, SIGKILL, ext4 fixture or copied-file truncation establishes this guarantee. |

### Boundary and outcome rules

Use production code through existing hooks in `owner.rs` and `owner/tests.rs`.
Fault controls and pause points must be compiled only into test builds, with
no environment-triggered production faults. Inject one chosen occurrence at a
known stage. Observe exactly which occurrence ran and fail if a planned fault
was never reached. Use the existing injected clock and allocation reservation
boundaries, not global allocator exhaustion or host resource exhaustion.
For real filesystem I/O, use fresh disposable private directories on qualified
ext4 (see [supported environment](PERSISTENCE.md#supported-environment)).
Use intentionally unsupported fixtures only to test explicit refusal.

| Point or fault | Oracle |
| --- | --- |
| Security/config validation, owner lock, prologue initialization, metadata create/write/sync/replace/dir sync | No bind before recovery/preflight. Invalid configuration leaves files untouched. Once initialization starts, a failure may leave a partial or valid pair per accepted contract. Diagnose exact phase, never auto-initialize or discard. Preserve exclusive locks through dependent descriptor disposal. |
| Prepare/allocate/scratch reserve, encode, pre-append decision, ordinary rejection or no-op | Reject without accepting a new mutation record or removing victims. Verify previous values, TTL links/accounting and prefix. Capacity preparation and required clock-floor publication may already have occurred. Expected typed rejection allows later requests. Fatal encode/file faults withhold success and stop. |
| Write returns interrupted, short, zero, ENOSPC/EIO or ambiguous failure | Retry only the already specified interrupted-write/short-write continuation within the same record. No replay of command. Verify exact bytes and offset, fatal owner on incomplete or uncertain append, no later append or success. Complete surviving canonical record is replayable even if acceptance was unobserved. |
| After full append, before apply, after partial composite victim removal, after apply | Kill or fault with followers excluded. A complete surviving effect replays atomically (old or whole effect according to surviving valid history). Partial in-memory application never serves a subsequent read or releases success. No partial composite record is accepted. |
| Floor publication, AOF sync, metadata write/sync/replacement/directory sync, barrier completion | Verify floor and prefix separately. `always` releases mutation success only after data and covering metadata barrier complete. `everysec` starts one-second scheduling at first dirty append, coalesces later appends, checks due work before FIFO and syncs healthy drain. `never` has no runtime mutation/shutdown AOF barrier. Initialization/recovery/repair and necessary floor barriers still exist. Sync failure stops service even after earlier dirty-policy successes. |
| Owner release, before/during response write, delivered response, disconnect | Record owner release and full socket write independently. Measure committed state and recovered prefix, preserve prior acknowledged replies and never claim delivery from an owner event. Client retry can duplicate effect. |
| Shutdown during recovery, queued/executing turns, close/unlock, stalled I/O or metadata operation | Stop publication or insertion at cutoff, preserve handed-off work on healthy drain, discard unstarted work on fatal stop. Check close in dependency order. Real watchdog termination exits nonzero. Never detach owner or allow a second writer. |
| Replay header/body/CRC chain, sequence, time, marker mismatch, semantic invalid victim, unknown version, incomplete tail | Refuse startup for corrupted complete records, missing synchronized history, incompatible versions or semantic inconsistency. An incomplete tail requires approved offline preservation and repair with exact evidence under the existing format-specific classifier. Reject unsafe or ambiguous inference, never append behind damage. |
| Repair preservation, backup fsync/dir sync, evidence revalidation, truncate, repair sync, recovery | Verify both originals, identity/offset/digest and approval match. Refused approval changes no primary bytes. Exercise interrupted repair using accepted repair contract, check preservation before truncation and refuse invalid result. Recovery succeeds only from validated pair. Reopen again without auto-repair. |

For process tests record the selected format, policy, security/eviction mode,
prior state and prefix, case ID, reached checkpoint, exact process exit reason,
client replies or closure, original AOF and metadata sizes/digests, decoded
surviving sequence and synchronized marker, reopening result and full state
including binary values, absolute deadlines, accounting and index integrity.
Use an independent expected-state oracle and golden record offsets/bytes.
Replay cannot serve as its own oracle. Compare restart at deadline−1, equality
(live) and deadline+1, backward and unavailable time with durable floor rules.
Repeated reopening must agree on semantic state at a controlled clock, while
accounting for legitimate recovery metadata/barrier updates.

Use separate copies for modeled loss below, at and above synchronized end.
At/above must also be valid complete prefixes and semantically admissible.
Loss below marker must refuse recovery. Retain both valid dirty suffix survival
and loss cases for `everysec`/`never`. Page-cache survival of all bytes after
SIGKILL is compatible with both policies. No one-second loss guarantee follows
from everysec scheduling. `always` requires the covered prefix on a valid
pair, with corruption/refusal still possible under device or filesystem faults.

## Runtime lifecycle contract

Preserve the validated startup settings and [security preflight](SECURITY.md#startup-and-credential-ownership),
including signal registration before blocking work or bind. In-memory serving
uses one constructed Store and one maintenance driver. Persistent serving uses
one scoped blocking owner and the existing independent watchdog. Reuse phase
and shutdown state rather than introduce a second coordinator.

| Lifecycle boundary | Required behavior |
| --- | --- |
| Preflight and recovering | Invalid settings, unavailable persistent clock, corrupt pair, failed locks or resource allocation fail closed. Owner progress reports completed work through existing hooks. No accept, AUTH, metadata, local PING or readiness event before private recovery, index/accounting reconciliation and required recovery barrier complete. A stop observed before readiness wins over simultaneous publication/bind. |
| Binding | Validate the actual endpoint after bind and at accept entry (and per stream). Post-recovery bind failure drains/closes owner and returns error, preserving its valid pair for reopen. Emit readiness only after serving entry checks. |
| Serving | Requests in socket order and one response at a time. In-memory wait cancellation releases partial guards/plans. Applied mutation finishes synchronously. Persistent insertion owns work under the queue mutex. Cancellation before handoff releases permit, after handoff leaves completion obligation with owner. Retain 16 request slots including execution. Preserve scheduled barriers/maintenance and local authorization outside FIFO. |
| Connection shutdown | Shared watch wins the biased select, including waiting for capacity, parsing, lock wait or response write. Close listener before joining connections. Preserve configured grace period (default 10 s), abort and observe remaining tasks on expiry. This drains handler lifetimes. It may truncate a reply or discard unread buffered requests. Tokio abort is cooperative, and a synchronous stage already executing can finish first. |
| Healthy persistent drain | Start the existing absolute 10 s drain bound once. Close insertion under the same mutex as handoff, keep queued and executing obligations in FIFO order and due barriers, skip new maintenance, finish checked close (including everysec final barrier) and join owner before reporting success. Client delivery is independent. No new owner after parent cancellation. |
| Fatal persistent stop | Owner error, unwind, lost sender or failure of owner supervision closes insertion, signals sockets, discards queued unstarted turns and disposes the exclusive owner under existing lock lifetime rules. Error/exit status must indicate failure. A blocked syscall can outlive cooperation. The progress watchdog or drain expiry terminates process with status 1. Preserve both 10 s bounds, progress only on completed stages and late-completion check even if monitor is delayed. |
| Unexpected memory service failure | An essential listener or maintenance failure must notify the other and active sessions, return an error and omit successful shutdown completion. In particular, an unexpectedly completed maintenance future must signal stop before waiting for listener cleanup. Treat an unexpected handler panic in the shared-storage path as a server failure. Ordinary network and validation errors remain per-connection. Do not silently continue after an invariant panic in shared storage. |
| Listener errors | Retain bounded existing backoff for transient accept errors (including interrupted/resource-pressure errors). Rate-limit retry diagnostics. Classify known permanent listener invalidity as immediately fatal. Fail closed on unexpected semaphore closure and join invariant failure. Use a budget of ten unclassified accept errors at the existing 100 ms backoff, reset on successful accept. Known transient errors consume none of that budget. On exhaustion signal stop and return failure. See the platform policy below. Do not use it to retry startup, mutations or owner failures. |
| Shutdown during preflight | Preserve early signal priority. Credential loading runs on the blocking pool. Bounded bytes, regular-file checks and O_NONBLOCK do not bound regular-file or directory syscall latency. Dropping the async waiter leaves blocking work running and runtime shutdown can wait indefinitely. On a signal during loading, retain join responsibility and deny all publication. Allow up to the existing shutdown grace duration (default 10 s) to finish and dispose the read-only loader. On expiry terminate with status 1 before runtime teardown, with no store, owner or listener created. Test a gated loader that returns before the deadline and a stalled subprocess at expiry. A loader stalled without a signal leaves service unready. Operators require an external startup deadline and process supervision. |

Poll completed handler joins even while waiting on accept. Use the existing
permit and JoinSet ownership so reaping cannot admit an extra connection.
For a fatal listener or handler failure propagate the stop to admission and
active sessions before joining handlers. In persistent mode a healthy owner
still owes completion of handed-off turns, and therefore receives healthy
queue drain with an overall nonzero service exit. An actual owner failure
uses the fatal-disposal path. Preserve failure cause while observing owner
close/join errors. For generic legacy handlers with no stop sender, bound
cancellation through the existing task set and propagate listener failure.

### M7E listener error policy

The locked Tokio 1.54.1 `TcpListener::poll_accept` checks reactor readiness,
calls Mio 1.2.5 accept, and registers the accepted stream. On GNU/Linux Mio
calls `accept4` with fixed `SOCK_NONBLOCK | SOCK_CLOEXEC` and its own
address buffer. `WouldBlock` is ordinarily consumed by Tokio's readiness
loop. Errors returned by registration also reach the same policy.

- GNU/Linux `EBADF`, `ENOTSOCK` and `EINVAL` are fatal. The fixed
  arguments and TCP listener ownership eliminate request-dependent invalid
  accept arguments. Invalid registration is an essential runtime failure.
- Retry interruption, aborted connections, descriptor/buffer/memory pressure,
  firewall rejection of a connection and the pending TCP/IP errors listed in
  [accept(2)](https://man7.org/linux/man-pages/man2/accept.2.html). In particular,
  Linux can return `EOPNOTSUPP` from a pending network error, so it is retryable.
- Mio's Windows path delegates to the standard library's listener accept.
  Winsock invalid descriptor, non-listening or invalid socket/type errors
  (10009, 10022, 10038, 10045) are fatal, and descriptor/buffer pressure
  (10024, 10055) is retryable. See [Winsock accept](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-accept).
  Portable error kinds cover invalid input, interruption, connection errors
  and recognized resource/network pressure. Other errors use the finite budget.
  Native Windows and other Unix runtime verification remains outstanding.
- Back off 100 ms after each retried error. Unclassified errors increment a
  counter, known transient errors leave it unchanged, and any successful
  accept resets it before per-stream checks. The tenth unclassified error
  is fatal without another backoff. Retry warnings are limited to one per
  second. Poll shutdown and completed handler joins throughout the backoff.
- Once a socket is accepted, endpoint mismatch and TCP_NODELAY failure
  remain connection-local. Unexpected task cancellation or panic during
  admission or graceful joining is fatal. Cancellation initiated by the
  listener's own forced shutdown is expected.

Owner health derives from phase, actual progress and the watchdog. PING,
ECHO and connection metadata can be answered locally and cannot certify owner
progress, a successful barrier or immediate availability of queue capacity.
Keep watchdog independent of Tokio and of metrics/log delivery. Test healthy
idle scheduling, saturation, due work priority, new arrivals, repeated progress,
watchdog boundary equality, parent loss and simultaneous ready/stop. A late
progress update must not extend either expired deadline. Permanent blocking
of the whole process, including a descheduled watchdog, requires external
supervision. Preserve existing shared-storage cancellation and bounded work.
No synchronous storage lock crosses an await and no storage or queue guard
crosses observability I/O.

## Observability contract

### Exposure and operator boundary

The accepted `INFO`, `INFO server`, `INFO persistence`, `COMMAND` and
`CONFIG GET` reply shapes and bytes remain authoritative
([M5 metadata](SECURITY.md#operational-metadata)). The current INFO bit is
configuration only. [ADR-009](adr/009-reliability-and-observability.md)
compares logs, explicit INFO, separate sockets and HTTP exporters. M7F implements
one explicit `INFO reliability` selector on the policy-bound executable path,
ASCII case-insensitive exact token match, returning a single RESP bulk. The
selector received M7A architectural approval and M7F independent
security/compatibility review.
Keep legacy generic entry points loopback-only and their existing replies when
no runtime metrics instance is present. Every other unsupported selector, glob,
extra argument and error precedence retains M5 behavior. No dependency on a new
listener, background exporter, configuration flag, reset operation or admin role.

Existing authenticated clients may read aggregates. In disabled-auth mode,
loopback clients have the same access. External binding keeps all M5 opt-in,
credential and endpoint restrictions. Network access is subject to existing
connection, pending-login, timeout, frame and response limits. An INFO query
must never observe the storage clock, touch recency, reserve storage or FIFO
capacity, acquire a shard/accounting lock or perform file operations. It is
handled after the session gate and before ordinary command dispatch, with
shutdown checks and ordered response writes. A query during saturation,
shutdown, failed owner or unresponsive process may fail to connect or complete.
External supervision uses readiness event, process status and probe deadlines.
A snapshot is a momentary diagnostic.

### Collection and overhead

One metrics instance per serving backend/runtime, initialized before readiness
and retained through drain. No global registry or cross-server state. Attach
private instrumentation to existing owning structures (Store/maintenance for
shared state, Queue/owner for persistent, and the policy-bound connection path)
and pass the same instance to local metadata. Reuse current construction and
observed owner paths where possible. Avoid adding required public config fields
or changing public constructor signatures. Library callers retain their
existing semantics. Review exact wiring before implementation, particularly
propagation into the private Exclusive store and pre-bind recovery.

- Use fixed-size atomic `u64` counters/gauges and a closed schema. Counters
  saturate at `u64::MAX` and set `counter_saturated:1`. Never wrap. Updates
  use appropriate atomic read-modify-write ordering (relaxed for independent
  statistics). Metrics never decide admission, durability, liveness or expiry.
  Lifecycle/watch synchronization remains in existing authoritative state.
- Record event once where it occurs, including on cancellation/unwind using a
  scoped guard for connection/permit lifetimes. Never infer live evictions from
  a SET reply or accepted append from bytes written. Only owning transitions
  publish metrics. Related derived fields (e.g. dirty lag, resident charge)
  are computed under the already held authoritative state or owner execution.
  Snapshots read each atomic once, independently. No cross-field coherence or
  monotonic progression assumed for gauges, especially while a turn is underway.
  At quiescent controlled checkpoints verify exact identities. Publish the
  recovered baseline once before readiness, and publish committed accounting
  after whole mutations/removals. Never publish victim-only partial application.
- Fixed budget proposal: at most 96 scalar fields, names at most 48 ASCII
  bytes, storage for metrics including atomics and instance overhead at most
  4096 bytes per runtime, at most 64 bytes additional per live handler/turn
  for lifetime and timing state. No per-key, per-command-name map, histogram,
  dynamically allocated labels, unbounded event queue or per-shard arrays.
  Use only a constant number of logical atomic updates per event or already
  counted removal (saturating atomic updates can contend).
  No additional traversal, polling or lock acquisition to gather metrics.
  Verify sizes and allocations on supported targets, including the bounded
  formatting/encoding allocations described below. If an exact metric cannot
  be sampled at an existing boundary within budget, review its omission or
  revised semantics before shipping it.
- Use existing monotonic time for durations and deadline categories. Metrics
  must not sample expiration time or alter clocks. Report cumulative duration
  in microseconds with truncation per observation and saturation. A fixed
  cumulative count and sum allow operators to derive interval means externally.
  Per-request latency distribution, RSS, per-key activity and detailed traces
  are deferred. No inferred performance or memory-ceiling guarantee.
- Hot-path instrumentation is allocation-free, with no awaits, blocking sink,
  I/O, metrics lock or retry queue. INFO formatting uses bounded scratch. Use
  fallible reservation where needed and return a fixed `ERR reliability metrics
  unavailable` (single line, under existing 46-byte error-text budget) on
  recoverable snapshot/formatting failure. If encoder or writer fails, retain
  the existing terminal connection behavior. Metrics errors never fail an
  accepted mutation, feed watchdog progress or change shutdown result. No claim
  of recovering from arbitrary allocator abort or process-wide failure.

### Metric schema and event semantics

The schema version is 1. Body begins `# Reliability\r\n`, followed by
fixed fields in the table order as `name:value\r\n`, with no client data. All
numbers are canonical unsigned decimal. Enum values below are closed ASCII
strings. A persistence-only value is `na` when AOF is disabled. A not-yet-known
age/value is `na`. Never report unknown state as zero. Include a fixed field
for saturation of gauges if wide arithmetic cannot be represented exactly.
The 73 fields have a maximum name length of 34 bytes. Using a
20-digit value allowance for every field, the body plus framing is at most
3188 bytes by schema arithmetic. Use the existing 2 MiB encoder, with an
8192-byte hard budget for this response and at most 32 KiB additional transient
formatting/encoding storage per in-flight query. Bound this per connection
under the existing admission cap, including slow readers. Reuse handler output
buffer. Verify exact golden bytes for the worst-case schema and each backend.
No new per-request lease or extra output pipeline.

In the table C is a process-lifetime cumulative counter, G is a current or
last-published gauge, and F is fixed for the process. Initialize C to zero.
Restart resets counters, including recovery counters, and rebuilds G from
surviving state. The recovered prefix is a baseline, not a live append.

| Field(s) | Kind | Definition and publication point |
| --- | --- | --- |
| `schema_version`, `backend`, `aof_format`, `aof_policy` | F | `1`, `memory` or `aof`, `na`/`1`/`2`, `na`/`always`/`everysec`/`never`. No configuration paths or host identity. |
| `phase`, `owner_phase` | G | Service `recovering`, `starting`, `serving`, `draining`, `failed`, `stopped`. Owner `recovering`, `serving`, `draining`, `failed`, `stopped` or `na`. Publish from existing lifecycle transitions, with service serving only after endpoint checks. `stopped` follows healthy completion. `failed` is sticky to exit. Values describe observed lifecycle state. |
| `uptime_us`, `counter_saturated`, `gauge_saturated` | G | Monotonic elapsed since instance creation. Flags sticky until restart for any counter/gauge saturation. Wide values clamp at `u64::MAX`. |
| `connections_accepted_total`, `connections_active`, `connections_closed_total` | C/G/C | Count each successful registered socket returned by Tokio `poll_accept` before FerriteKV endpoint/socket setup validation. Active counts these admitted socket lifetimes, including pending auth and setup until drop. Increment closed exactly once, including setup failure and task cancellation. At quiescence accepted = closed + active (before saturation). Held pre-accept permit isn't active. |
| `accept_errors_total`, `connection_limit_waits_total`, `handler_panics_total` | C | Errors returned by Tokio `poll_accept` (including readiness, accept and registration errors), one per admission attempt whose permit acquisition first returns Pending (including scheduler deferral), and observed handler panic joins. No count per poll or backoff tick. |
| `close_eof_total`, `close_io_error_total`, `close_idle_timeout_total`, `close_frame_timeout_total`, `close_write_timeout_total`, `close_login_timeout_total`, `close_protocol_total`, `close_auth_budget_total`, `close_quit_total`, `close_shutdown_total`, `close_encode_total`, `close_setup_total`, `close_owner_total`, `close_cancelled_total` | C | Exactly one primary termination reason per accepted socket. EOF includes partial tail. Distinguish transport read/write error, idle, partial frame, write deadline, login deadline, malformed/full incomplete frame, auth cutoff/re-auth failure, QUIT, signal/fatal watch cancellation, encode failure, FerriteKV endpoint/socket setup after a successful `poll_accept`, queue lost/no response, cancellation or unwind before other reason. An observed watch cutoff wins. Otherwise first terminal reason selected by actual control flow. If terminal error/QUIT reply itself fails, count the write failure/timeout. Corresponding protocol/auth counters still count detection. Login deadline wins a tied timeout before login. |
| `frames_decoded_total`, `protocol_errors_total`, `command_errors_total`, `authorization_denied_total` | C | One per completed syntactic request (including AUTH/INFO/empty array and denied frames), one per terminal malformed or full incomplete frame detected, one per authorized command/metadata validation error, one per invocation of the gate denial path (including failed AUTH and invalid QUIT arity). Separate decode and command errors. No suffix decoding after terminal. |
| `auth_success_total`, `auth_failure_total` | C | Pending login transition only after complete successful reply before deadline, and failed AUTH decisions (including wrong arity/candidate as defined by gate). Disabled-mode successful ordinary traffic is not login. Use the gate's `denial(..., true)` classification, including invalid AUTH arity in open mode. Disabled-mode AUTH with valid arity and successful reauthentication add neither login nor failure. No credential-length or value observation. |
| `ordinary_started_total`, `ordinary_results_total`, `ordinary_rejected_total` | C | One per validated ordinary executor/queue invocation (includes PING/ECHO), one per returned ordinary response, one per expected typed backend rejection among results. Cancellation/no owner result contributes no result. Persistent turns completed after client disconnect are counted separately below. No successful-reply inference from these counts. |
| `responses_written_total`, `response_write_us_total` | C | Full successful write observed by the handler within its effective deadline (including error, QUIT, AUTH and metadata replies), plus summed elapsed microseconds of those same completed writes. OS write completion, independent of client receipt. Partial writes and timed-out responses add neither. |
| `resident_entries`, `resident_payload_bytes`, `resident_charge_bytes` | G | Last published whole-transition R, P and wide `P + 256R`, from existing accounting. Resident includes unswept expired entries. No exact DBSIZE or RSS claim. |
| `storage_entry_rejected_total`, `storage_payload_rejected_total`, `storage_memory_rejected_total`, `storage_record_rejected_total`, `storage_reservation_rejected_total` | C | At final expected storage preparation/admission error by typed reason, exactly once per actual backend turn, including abandoned persistent turns. Intermediate capacity checks and aborted preparation do not count. Separate record/effect bound and reservation failures. |
| `evicted_live_total`, `expired_removed_total` | C | Count each committed live eviction victim and each physical removal or replacement of a resident classified strictly expired by the existing decision (including lazy cleanup, DEL, EXPIRE, replacement, pressure and maintenance where applicable). Exclude explicit removals of live keys and replay. Count only committed whole transitions. Never sample time for a metric or increment on sampling/rejected plan. |
| `maintenance_cycles_total`, `maintenance_inspected_total`, `maintenance_removed_total`, `clock_failure_reports_total` | C | Count completed cycles, actual visited expiration candidates and removed expired residents returned from existing cycle/sweep. Reuse work stats. Persistent `Exclusive::maintain` currently returns only removals. Extend private stats at the same sweep to publish equivalent actual work. Clock failure reports count coalesced consumed warning events at existing rate-limited reporting, not every failed sample. |
| `queue_pending`, `queue_executing`, `queue_handoff_total`, `queue_turn_completed_total`, `queue_discarded_total`, `queue_reply_lost_total`, `queue_wait_us_total` | G/G/C/C/C/C/C | Pending FIFO length, 0/1 executing ordinary owner turn, successful insertion count, successful or typed-rejected owner turn after the completed/deadline/phase check and before result release, fatal unstarted disposals, completed turns whose oneshot send fails because the receiver dropped, and cumulative insertion-to-dequeue wait for dequeued turns. Publish from locked queue state or owner transitions. Excludes local PING/ECHO and pre-insertion wait from FIFO delay. All are `na` in memory mode. Reserved permits plus pending/executing obey the actual 16-slot bound independent of snapshot. |
| `aof_appended_sequence`, `aof_applied_sequence`, `aof_synchronized_sequence`, `aof_dirty_records`, `aof_end_bytes` | G | Last complete accepted append, completed application, covered marker installed after successful barrier, append sequence minus synchronized sequence computed by owner, and accepted end offset (including prologue). Initialize from recovered prefix/marker. No growth from rejected/no-op commands, partial write or floor-only update. `appended` may exceed `applied` and `synchronized` while in flight. |
| `aof_appends_total`, `aof_barriers_total`, `aof_barrier_failures_total`, `aof_barrier_us_total`, `aof_replayed_records_total` | C | Completed new record append, completed covering AOF/metadata barriers (including initialization/recovery where a covering barrier completes), attempted barrier that fails, summed elapsed duration of successful barriers, and complete records semantically replayed in this startup. A floor-only publication is not a covering barrier. Composite is one append. No replay increment to live eviction/append counters. |
| `owner_progress_age_us`, `owner_failures_total` | G/C | Elapsed since last completed progress event (zero at creation, `na` if no owner). Idle scheduled wake drives watchdog independently. Age is informational. Derive from existing progress boundary, using monotonic relative time with no future-wake timestamp misinterpretation. Count first fatal owner transition once, including panic/close failure. Watchdog exits may prevent a final snapshot. Supervisor exit status is authoritative. |

The M7F implementation review approved application-observed accept statistics
at the existing Tokio `poll_accept` boundary. Tokio can consume internal
readiness retries and can fail registration after a successful OS accept.
FerriteKV observes only the returned registered socket or returned error,
without the underlying syscall outcome or error origin. Thus an OS-accepted
socket whose registration fails contributes one accept error and no admitted
lifetime. Internally consumed `WouldBlock` retries contribute no accept error.
The connection identity and exact close-reason accounting apply to these
application-observed lifetimes. This preserves the reviewed M7E accept policy.

SET preserves the existing physical-residency decision. When an eviction plan
already has a protected decision time, a replaced target can be classified at
that time. A SET without such a time does not obtain an expiration observation
for statistics. Expired removals in replay are excluded from live statistics.

For quiescent persistent fixtures before saturation use the authoritative
prefix/marker to verify `dirty = appended − synchronized`, `applied = appended`
when healthy, and synchronized ≤ appended. Verify `always` success requires
covered sequence at release, while dirty-policy success permits positive lag.
An owner stopped during partial application has no serving snapshot guarantee.
For healthy drained queues the handoff count equals completed turns. After
fatal disposal an executing failed turn may account for the difference between
handoff, complete and discarded. A live client result can be lost at any later
stage. Response counters include local and error responses and the current
INFO request's decoded frame, since decoding precedes collection. That INFO
response's write becomes visible only in a subsequent observation.

### Diagnostics and failure isolation

Keep the existing readiness log fields for executable fixtures and operator
startup, and fixed lifecycle/error classes for recovery refusal, owner failure,
watchdog expiry (when observable without delaying termination), shutdown
initiation/completion and forced cancellation. Rate-limit repetitive accept
and clock diagnostics using monotonic windows and existing warning policy.
Ordinary protocol abuse must not create one log per rejected frame. Audit
existing debug peer-address and error rendering before extending output.
New diagnostics use only fixed enums, aggregate counts, sequence/offset and
bounded times. No keys, values, raw request or response, credential lengths,
password paths, IP/client identity labels, environment dumps, arbitrary command
strings, raw filesystem/error text or secrets in metrics or new diagnostics.
Retain diagnostic redaction tests for startup/failure paths and panic output.
Avoid new synchronous sink calls at mutation or watchdog boundaries. Logging
may itself be unavailable or blocked. Metrics collection has no sink dependency,
and watchdog termination must remain independent of diagnostics.

Operators can use aggregate close reasons for deadline/protocol pressure,
capacity waits and queue age for saturation, resident charges and rejection/
eviction counts for admission pressure, clock reports and maintenance removals
for expiry, and sequence lag/barrier failures for persistence diagnosis. A
process restart resets readings. Infer intervals only within one instance.
Polling incurs ordinary connection bandwidth and capacity. Test saturation,
unknown/malformed INFO, slow writer, closed connection, disabled or failed
snapshot formatting, counters near saturation, parallel events, and
independence of two servers. No log or metric is authorization for offline
repair, or proof of delivery, media durability or production suitability.

## Retained M6F intermittent observations

Both findings remain in the [M6F acceptance record](milestones/M6-ACCEPTANCE.md).
At M7A, the private evidence directories named there were accessible read-only.
`sha256sum -c SHA256SUMS --quiet` and `sha256sum -c FINAL-SHA256SUMS --quiet`
passed in `m6f-verification.LZA62AaI`. The `SHA256SUMS` checks also passed
in its `corrective/` subdirectory, `m6f-corrective-host.CZO8fBRr` and its
`compatibility.2bg0Dovx/` subdirectory. The following original log excerpts
and passing result counts were examined without altering evidence. No
reproduction experiment was executed in M7A.

### M7 observation 1 — Busy during composite reopen test

`m6f-verification.LZA62AaI/first-final-rust-tests.log` records
`composite_is_one_record_and_recovers_under_both_policies` panicking at
`src/persistence/owner/tests/memory.rs:20:88`, `Err(Busy)` on open, with
333 library passes and one failure. The subsequent suite passed 406 tests.
The failing log lacks a backtrace and the exact open/close/child event order.
The current test loops over all three durability policies, creates a format-2
composite and reopens with each of the two eviction policies. The shared open
helper is used for initialize and reopen, so the log alone cannot identify
which policy or specific acquisition failed.

Independent M6F review demonstrated the flock lifetime mechanism: a Linux
open-file description can remain locked while an inherited descriptor lives,
even though the parent's descriptor was closed and the inherited descriptor
has close-on-exec set. The [corrected ownership guard](../src/persistence/owner/files.rs)
explicitly unlocks from the acquiring PID only after dependent descriptors
close. The accepted seven regressions include a clone surviving checked close
and implicit drop, foreign-process PID guard, recovery failure/unwind, fatal
owner disposal and repair ownership. They establish correction of the
mechanism. The retained `corrective/red.log` shows both immediate acquisition
regressions fail with WouldBlock before correction. `green-final.log` shows
three descriptor checks pass, the 20 `repeat-*.log` files each show three
passes, and the supported-host `ownership.log` shows seven passes. The sandbox
lifecycle failures at trusted-path validation remain recorded in M6F. These
results leave the exact historical schedule unresolved. Abrupt death
or unlock failure may still leave the lock held until all references close.

M7B investigation, led at the persistence/file-ownership boundary:

1. Preserve original logs, source revision, correction patch, before/after
   regression results and the full-suite identities. Review `Temp` naming,
   `Directory::acquire`, lock guard field/drop order, initialization/reopen
   helpers and every child launch that can overlap. Check all required
   descriptors are close-on-exec and that the acquiring PID controls unlock.
2. On disposable supported ext4, hold a cloned lock descriptor across ordinary
   owner close/drop using existing regressions. Add a controlled real child
   retaining an intentionally transferred descriptor until parent permit.
   Use safe stdio/descriptor transfer APIs in tests and an explicit handshake.
   This tests the inherited open-description mechanism under a different,
   controlled schedule. Compare the pre-correction source in an isolated copy
   if necessary with the reviewed M6 correction, retaining both logs.
   Contender must get immediate Busy while the live owner holds ownership,
   acquire immediately after checked disposal despite the retained description,
   and remain protected from unlock by a foreign process. Test actual process
   death with a retained reference separately, where immediate acquisition may
   correctly fail. Never retry Busy, adopt another instance or relax locking.
3. Instrument test-only acquire, descriptor duplication/inheritance, close,
   unlock attempt/result, scope exit, child spawn/exec readiness and reaping.
   Record monotonic offsets, parent/child PID, case and attempt, lock device/
   inode and FD identity/flags (test fixtures only). On unexpected Busy inspect
   own and test children's `/proc/<pid>/fd`/`fdinfo` and relevant lock entries
   before cleanup, when available. Distinguish concurrent genuine owner,
   inherited reference, failed unlock, directory reuse and unrelated OS error.
   Missing descriptor evidence stays explicit. No untrusted trace text may
   enter runtime logs.
4. Compare controlled overlap with ordinary concurrent suite scheduling. A
   match must identify the actual causally retaining reference and sequence
   before classifying a recurrence. A different mechanism receives a separate
   regression and review. No historical causal claim follows solely from the
   descriptor regression or a green repetition.

### M7 observation 2 — WouldBlock in crash-test reader

`m6f-corrective-host.CZO8fBRr/rust-tests.log` records
`composite_tcp_crash_checkpoints_and_independent_suffix_loss` panicking at
`src/persistence/owner/tests/crash.rs:90:26`, error OS code 11, `WouldBlock`,
with 340 library passes and one failure. Manifest-verified logs under
`crash-diagnostic.9BT4qwUq/` show three isolated passes (0.40, 0.37 and
0.39 s per M6F record) and a subsequent ordinary concurrent pass with 341,
7, 38 and 27 tests. The exact timeout cause, target/policy iteration and child
phase remain unknown. No change to timeout, test assertions or concurrency
occurred between those runs.

The actual [crash harness](../src/persistence/owner/tests/crash.rs) redirects
child stdout to a UnixStream pair, sets a five-second read timeout and uses
`BufReader::lines().take(16).map(|line| line.unwrap())`. Both human-readable
listener readiness and bare `checkpoint reached` text travel there. A pause
uses a ten-second sleep fail-safe. The parent searches for readiness, issues a
rejected SET and then the candidate, searches for the checkpoint (or reads the
success reply), kills and reaps. A socket-read timeout can surface at either
search with the same unwrap. A cap on lines does not limit bytes of a line or
establish an absolute phase deadline. Existing executable log polling has
other constraints (8 KiB read cap, per-phase 15 s wait, explicit child status)
and should be reviewed for consistent capture and cleanup.

M7B investigation, led at the subprocess harness boundary with persistence
owner/runtime responsibility for any demonstrated production fault:

1. Preserve the historical failure and passing logs. On the accepted source
   record test/format/policy/target and phase before spawn, readiness wait,
   connect, rejected command, candidate write, checkpoint wait, delivered
   reply, kill and reap. Correlate child startup/preflight, lock acquisition,
   replay stages, readiness and selected owner checkpoint. Record child PID,
   exit status or alive state, last phase and last progress, elapsed monotonic
   time and remaining deadline, actual received control bytes/line count,
   EOF/timeout/error, bounded stdout/stderr excerpts and truncation indicator.
   Record host, kernel, mount, Rust version, filtered environment settings,
   parallelism, child counts and resource constraints. Never dump environment
   or credentials. This distinguishes early child exit, initialization/lock
   failure, slow recovery, missed hook, blocked writer/reader, missed marker,
   line exhaustion and scheduling delay hypotheses. The existing evidence
   cannot select among them.
2. Prove the harness separately with synthetic children: phase success,
   fragmented message, delayed/missing/wrong/duplicate marker, output cap,
   premature EOF, explicit failure exit, stalled child and failed cleanup.
   Recommend a dedicated test-only control channel (private Unix socket with
   bounded fixed messages, case/phase/occurrence and child identity) using
   ordinary safe std APIs, separate from bounded stdout/stderr diagnostics.
   Child announces readiness after actual serving validation. At target
   checkpoint send the matching message and block on explicit parent control
   with a fail-safe deadline. Parent acknowledges only expected phase, then
   sends SIGKILL and verifies status. Use an explicit acknowledgement when
   appropriate for non-crash schedules. Preserve actual command/reply and
   checkpoint assertions, five-second readiness/checkpoint budget, kill/reap
   bound, and existing watchdog deadlines. Use absolute monotonic budgets and
   structured errors instead of unwrapping reader errors.
3. Reuse the revised harness with existing owner fault hooks. Require at least
   one gate reached for each case and preserve exact original record/prefix/
   recovery assertions, including the rejected request before the candidate,
   partial byte count and delivered-policy cases. Do not make test progress
   depend on human logging, tracing filtering or a sleep-based race. If
   instrumentation changes a timing schedule, record that fact and compare
   with original instrumentation. A harness correction alone cannot prove the
   historical timeout mechanism.
4. Isolate both observations, then deliberately overlap child spawn/lock
   disposal, crash readers, queue saturation and normal parallel suite.
   If a recurrence appears, stop advancement, preserve the first failure,
   reproduce the smallest controlled matching phase and correct the actual
   defect with red/green regression. Do not extend timeouts or classify
   WouldBlock as a permissible result. Keep any timeout as a failed attempt.

### Investigation bounds and disposition

Prospectively record the case list, seeds and controlled schedules before
execution. Minimum M7B evidence per observation: one controlled mechanism
or harness test set, 20 ordinary-parallel focused invocations of its relevant
regression group, and three normal concurrent full-suite invocations after
any correction. Also compare three isolated original test invocations and
one controlled overlap of crash child and ownership lifecycle per format.
Cap the focused phase at 10 minutes per group and each full-suite invocation
at five minutes with checked external process cleanup. These are enclosing
investigation limits, not revised internal timeouts. Reaching a cap is an
incomplete investigation, with partial counts and logs retained. A failed
attempt remains a failure even if later invocations pass. No indefinite loop
until green, serial-only acceptance, retry on Busy/WouldBlock, delayed checks
or weakened assertions. Investigations may conclude without reproducing the
historical schedule. Report tested mechanisms, remaining hypotheses, diagnostic
coverage and any reproduction limits. Independent review must explicitly
accept the residual uncertainty before integrated M7 acceptance. Any current
unexplained failure blocks acceptance. Historical observations remain in the
M6F record even if a deterministic cause is later established for a new case.

## M7B execution status

The [M7B review record](milestones/M7B-REVIEW.md) reports the scoped harness,
controlled descriptor-transfer and death tests, exact inventory, historical
investigation outcomes and all first failures. Both M6F schedules remain
unresolved. The supported-host verification passed the controlled group,
both 20-invocation investigation groups and three ordinary concurrent
421-test full suites. Historical startup failures remain recorded with
unresolved causality. M7B received independent acceptance at
`12656b4da5a19ca06202bc0e726b59692676d091` with 421 default tests and
[CI #70](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50792274598)
completed successfully on that revision. M7C received separate authorization.

## M7C execution status

The [M7C review record](milestones/M7C-REVIEW.md) records deterministic R5–R7
verification, independent oracles, synthetic corpus replay and the exact
421-name baseline comparison. R5 and R6 deterministic verification received
independent approval, including the competing-header diagnostic distinction.
The targeted follow-up adds authenticated persistent frame-assembly and
response-write deadline evidence, retaining all 429 reviewed tests. The
follow-up suite passed all 430 default tests. Separate tooling preparation
remains outside the deterministic checkpoint pending approval.
Coverage-guided execution requires separate tooling approval and remains
outstanding. M7C integrated acceptance remains pending independent review,
coverage-guided evidence and revision-specific green CI.

## M7D execution status

M7D received independent engineering acceptance at
`b72171fa029ba342223c8cb7c19cbb272bd97964` with 438 default Rust tests,
294 verified process-crash scenarios and
[CI #72](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50812672151)
completed successfully on that revision. The [M7D review record](milestones/M7D-REVIEW.md)
preserves the fault matrix and historical first failures. Its private accepted
evidence is retained at `m7d-verification.b72171f/` under the Ferrite evidence
directory. M7E received separate authorization. Coverage-guided M7C acceptance
remains outstanding for integrated M7.

## M7E execution status

The [M7E review record](milestones/M7E-REVIEW.md) and
[R11–R13 evidence matrix](milestones/m7e/evidence-matrix.md) describe the
runtime changes and locally verified coverage. Local consolidated
verification encountered unresolved readiness failures. Independent
[CI #73](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50847951463) passed all 452 default Rust tests on a dedicated ext4 fixture
filesystem. M7E is functionally accepted for R11–R13 on that evidence.
The local failure observations remain preserved without a proven cause.

## M7F execution status

The [M7F engineering review](milestones/M7F-REVIEW.md) and
[R14–R16 evidence matrix](milestones/m7f/evidence-matrix.md) record the
observability implementation, 21 locally verified focused regressions and
473-test inventory retaining all 452 accepted names.
Independent engineering review is complete.
[CI #75](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50896072576) passed all 473 default tests,
Clippy and release compilation. Integrated M7 acceptance remains pending.

## M7G execution status

The [M7G engineering review](milestones/M7G-REVIEW.md),
[36-configuration ledger](milestones/m7g/configuration-coverage.tsv) and
[R2–R17 evidence reconciliation](milestones/m7g/evidence-matrix.md) record
locally passing deterministic R17 common scenarios and preflight/reopen
rejections. All 473 accepted default test names and assertions are retained;
the candidate inventory contains 478 tests. Focused new regressions ran on
the supported host with real IPv4 loopback and private ext4 fixtures. The
retained fault, process-crash, routing, parser, security, lifecycle, metric
and Redis correctness/client fixtures provide the accepted supplementary
evidence. Full ordinary-parallel candidate tests and release compilation are
deferred to independent GitHub Actions verification under the resource-aware
local verification authorization. M7G deterministic verification is
independently accepted after [CI #77](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50908700254) passed all 478 default Rust
tests, Clippy and release compilation. The subsequent hosted verification and explicit disposition of retained observations are recorded in [M7 acceptance](milestones/M7-ACCEPTANCE.md). Final integration CI remains required.

## Integrated matrix and regression ownership

Use the [M7 matrix](ROADMAP.md#deterministic-m7-acceptance-matrix) as the minimum
reviewable ledger. Reuse accepted M2–M6 cases where their exact oracles cover
rows. Record test names, configuration tuples and boundaries exercised, gaps,
new cases and actual outcomes. A test name or aggregate count alone is
insufficient evidence of a configuration cross-product.

Required runtime tuples for the integrated common scenario (fresh isolated
service for each):

| Runtime | Formats/policies | Memory policy combinations | Auth modes | Count |
| --- | --- | --- | --- | ---: |
| Shared in-memory | No AOF | noeviction unbounded approximate ceiling, noeviction finite ceiling, sampled-lru finite ceiling | disabled, required | 6 |
| Exclusive owner | Format 1 × always/everysec/never | noeviction without/with finite ceiling | disabled, required | 12 |
| Exclusive owner | Format 2 × always/everysec/never | noeviction without/with finite ceiling, sampled-lru finite ceiling | disabled, required | 18 |
| **Total** | | | | **36** |

Here the absent approximate ceiling still retains resident and payload limits.
Also test invalid sampled-lru without ceiling or with format 1, mismatched
format on reopen, invalid security/memory settings and ineligible external
binding, before side effects at their documented precedence. Use real IPv4
loopback for each tuple and preserve accepted IPv6 and restricted external
policy unit/integration evidence. External host deployment remains separately
gated. For the common scenario use a fixed synthetic binary key workload and
controlled clock. Include a successful and a rejected login (when required),
NOAUTH on pre-login mutation/metadata, pending-to-normal pipeline, PING/SET/
GET/EXPIRE/TTL/EXISTS/DEL/DBSIZE and QUIT. Empty and binary values, duplicate
batch keys, command error followed by valid request, malformed terminal suffix
and another connection remaining usable. Establish no mutation on denied
frames, live equality and post-deadline expiration, admission at ceilings,
committed live/expired-victim behavior or rejection according to policy. Use
one-shard scripted decisions for the pressure oracle and repeat the contention/
changed routing scenarios at 3, 16 and 64 shards, reusing accepted all-64
budget tests. Verify final map, TTL/index/R/P/V/A accounting and reply order.
On persistent tuples compare exact canonical effect sequence and marker,
perform normal checked stop and reopen twice at controlled time. Check metrics
against authoritative events at quiescence after M7F.

Boundary-specific coverage supplements the common scenario. Exercise every
Stage and applicable fault class in each format and policy for ordinary
effects, and every applicable format-2 composite boundary under every policy.
`PartialApply` applies only to composites. An everysec due/final barrier is
specific to everysec, per-mutation covering sync to always, and never must
show absence of these barriers. Initialization/recovery/floor/repair barriers
apply to all policies. Use both auth modes for TCP termination at before-append,
partial/full append, after apply, release and delivery, and include format-2
partial composite application. For offline damage cover both formats, all
policies and v2 semantic victims, with fresh copies and both valid and invalid
repair outcomes. For non-network owner tests authentication is inapplicable.
Review any genuinely unreachable stage/policy combination with a reason and
an absence assertion, not a silently skipped case. M7G retains the pinned
Redis 6.0.16 ordinary-command and client correctness fixtures in their accepted
configurations (disabled eviction for Redis comparison, explicit model for
sampled LRU), without timed workload or research qualification.

### Test infrastructure requirements

- Default tests run with the normal concurrent Rust harness. Control scheduling
  via barriers, test hooks, channels or manual polls. Sleep is allowed for a
  verified time contract or bounded status polling, never as the primary
  assertion that another task reached a stage. Child fixtures use explicit
  address/phase handshakes, ephemeral ports, unique private paths and bounded
  worker counts. Sanitize all FerriteKV overrides, crash selectors and inherited
  tracing controls. Maintain real socket and trusted-mount checks. Scope
  stage/clock/write scripts to their owning test or child, reset thread-local
  controls on completion/unwind and bound any retained event history. Detect
  unreached script actions and cross-case contamination.
- Bound waits by absolute phase and overall deadlines. For new control messages
  use at most 256 bytes/message and 64 messages/case. Fail on cap exhaustion,
  invalid or missing message, premature EOF, child exit or wrong identity.
  Keep diagnostic capture to 64 KiB per stream per child, drain concurrently
  without unbounded allocation and record truncation. Check caps/overflow and
  fail when diagnostic evidence needed by a test is lost. The child must not
  block solely because the diagnostic parent is waiting for a control event.
  Preserve existing assertion-relevant log data and thresholds in existing
  tests until an independently reviewed harness change establishes equivalent
  or stronger assertions. Use a bounded suite-level deadline in diagnostic
  runs and clean up only owned fixtures after child exit/reap. On panic and
  timeout retain bounded first-failure evidence before cleanup, verify no live
  children, leaked locks, mounts, channels or reusable permits. Cleanup failure
  is itself a failed test. CI ext4 files and normal trusted-path assertions
  cannot be bypassed to accommodate sandbox or host setup failures.
- Track each regression at the originating subsystem, with a deterministic
  reproducer, invariant, test name and affected configurations in the milestone
  evidence. Protocol owns frame/response and corpus findings. Server owns
  lifecycle, auth/transport and metric exposure. Storage owns accounting and
  expiration/eviction transitions. Persistence owns journal, replay, descriptor
  and watchdog semantics. Shared test harness changes belong to the test
  boundary with the affected subsystem reviewing the retained assertions.
- Record exact source/working-tree digest, test inventory and command, platform,
  filesystem, toolchain and lock digest, case seeds/inputs, process phases,
  outcomes, negative attempts and reproducible evidence hashes. Pin supported
  comparison tools and redact captured output. Report unavailable or unsupported
  test environments separately from code failures, retaining both results.
  Do not reduce default test count by moving cases to ignored suites, change
  normal concurrency to evade a race, or replace real TCP/ext4 oracles with
  mocks. Compare all 413 baseline names and assertions to the new inventory.
- Each later implementation increment runs every repository verification
  command in [AGENTS.md](../AGENTS.md), including actual clean concurrent
  `cargo test --locked`, plus its focused matrix and CI. Preserve both initial
  and final results. CI must pass for the reviewed revision. A development-only
  fuzz job, dependency/toolchain change or expanded CI fixture requires its
  own reviewed scope. Integrated acceptance records all rows, uncovered
  combinations, and disposition of both intermittent observations. M7A is
  documentation only and stops at independent architectural review.

## Remaining limitations and review decisions

- Review the proposed INFO extension and aggregate access model against M5,
  including exact legacy bytes and denial precedence. No separate admin role
  exists. The schema and budget must be verified before exposure.
- Review the accept failure classification and budget and exceptional memory
  supervisor behavior. The proposed bounded credential-loader shutdown and
  process-wide scheduling limitations need independent review. The watchdog is
  independent of client socket response and log availability. Actual termination
  depends on OS scheduling and process-exit behavior.
- Metrics publication at all existing accounting and commit boundaries must
  preserve lock order, cancellation and allocation guarantees. Prove cost
  bounds structurally and with deterministic size/work assertions. Measured
  performance, high-water allocation/RSS behavior and throughput overhead
  remain for separately authorized measurement.
- Both retained M6F schedules remain unresolved after M7B investigation.
  The historical M7B readiness failures also remain unexplained. The
  supported-host verification passed without changing the reviewed
  implementation or test deadlines. See the
  [M7B review record](milestones/M7B-REVIEW.md).
- Local supported ext4 and actual process kill establish bounded evidence
  for the tested scenarios. Disk exhaustion, AOF growth, corrupt or dishonest
  devices, OS page-cache loss, hostile hosts, external deployment, research
  host qualification and arbitrary process stalls require separate evidence.
  Automatic restart, repair and client mutation retry remain outside the proposed
  contract, as does hardware power-loss qualification.

## Integrated M7 disposition

The final [M7 acceptance record](milestones/M7-ACCEPTANCE.md) supersedes the
historical pending statuses in the individual checkpoint descriptions.
Acceptance is limited to the exercised contracts and the verified revision.
Historical failures and their unresolved causes remain tracked. No local host
qualification, power-loss, performance or release guarantee is implied.
