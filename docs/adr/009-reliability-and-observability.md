# ADR-009 — Reliability verification and bounded observability

- Status: Accepted (M7A independent architectural review, exact commit `90cdd44ea6428bac5f6262c0ca933874a91f7e3a`, [CI #69](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50632942264))
- Entry: `384f25003adcfd3dbe704e2469a9069956c682ad`, `m7/reliability`
- Functional baseline: `m6-functional-baseline` (`89883ad1078beccf5d47a49a334bb5b6cb4e186d`)

## Context

M1–M6 already provide bounded RESP2 parsing, cancellable connections, atomic
shared storage, bounded expiration and eviction, an exclusive persistent
owner with a progress watchdog, and authenticated dispatch. M6F accepted 413
default Rust tests and retained two intermittent observations whose exact
historical schedules are unresolved. The existing correctness contracts and
[acceptance record](../milestones/M6-ACCEPTANCE.md) are prerequisites for M7.
The [reliability contract](../RELIABILITY.md) inventories the code, specifies
test oracles and metric semantics, and defines the outstanding investigations.

## Decision

1. Extend existing deterministic tests with bounded generated malformed input,
   independent request/response oracles and a separately invoked coverage-guided
   parser campaign. Promote minimized failures to ordinary deterministic tests.
2. Use the existing test-only owner stage hooks, scripted writes, clocks and
   synchronization controls. Add narrowly scoped hooks only for uncovered
   boundaries. Distinguish returned faults, unwind, real SIGKILL, offline
   corruption/suffix-loss models and hardware durability. Keep captured crash
   images intact. Repair only through the accepted offline procedure.
3. Preserve the single owner, 16-turn admission limit, FIFO cutoff, barrier
   semantics and independent watchdog. Harden exceptional exits and verify
   supervision from preflight through checked close. Retain immediate connection
   cancellation, bounded handler joining and healthy owner drain. An unexpected
   essential-task exit must stop service with failure. Recovery and endpoint
   verification precede readiness. Never start a substitute owner in process.
4. Collect fixed, process-local cumulative counters and bounded gauges at the
   subsystem that owns each event. Publish independent atomic observations.
   Derive related values at their owning transition. Collection has no async
   work, storage access, client-controlled labels or dependency on a sink.
   Keep the existing lifecycle diagnostics for startup, fatal exit and recovery.
5. Subject to review, extend the authorized metadata path with one explicit
   `INFO reliability` section. Preserve the exact existing INFO default,
   `server` and `persistence` replies, COMMAND and CONFIG GET. This is a
   deliberately scoped addition to the M5 supported INFO sections, using the
   same authorization, endpoint, timeout and encoding contracts. No operator
   privilege distinct from existing authenticated access is introduced.
6. Diagnose the two M6F observations before integrated acceptance. Preserve
   first failures, instrument causal boundaries and require deterministic
   regression evidence for any correction. Bounded unsuccessful reproduction
   remains an explicitly open observation requiring independent disposition.

### M7F accept observation clarification

M7F review explicitly approved the existing Tokio `poll_accept` result as the
observation boundary. A successful result represents an application-observed,
registered socket before FerriteKV endpoint and socket setup. It starts one
active lifetime and ultimately one close reason. Every returned error counts
once as an accept error, including readiness and registration failures. Tokio
can consume readiness retries internally and can fail registration after a
successful OS accept. The interface therefore describes application-observed
results and admitted lifetimes. Underlying OS accept syscall statistics are
outside this schema. This clarification preserves the M7E accept error policy
and the fixed 73 fields, with no raw socket or dependency change.

Connection permit waits use the first Pending acquisition poll per admission
attempt. Cooperative scheduling may contribute to that observation; the
counter does not establish exact semaphore exhaustion.

## Alternatives considered

| Choice | Benefits | Costs and disposition |
| --- | --- | --- |
| Exhaustively enumerate all streams, or use only a randomized fuzzer | Broad input exploration | Exhaustive search is infeasible. Random-only runs lack stable regression coverage. Use a finite boundary matrix, deterministic generated cases and separate bounded coverage-guided runs. |
| Generic filesystem abstraction or public fault controls | Uniform injection API | Broad changes to ordering, security and owner interfaces. Prefer existing private test hooks and real filesystem/process tests. |
| In-process restart or transparent retry after owner failure | Potential availability | Ambiguous writes, duplicate mutations and ownership risk. Fail closed, require external restart and normal recovery. |
| Drain all client pipelines on shutdown | More replies may reach peers | Unbounded backlog, slow readers and new work after cutoff. Keep existing client cancellation and drain only handed-off owner turns on healthy stop. |
| Periodic logging of all metrics | No command extension | Can miss between reports, depend on log sink and add scheduling/I/O pressure. Keep lifecycle events and use on-demand collection. |
| Dedicated HTTP/Prometheus endpoint | Standard scrape tooling, independent client connection | New listener, parser, exposure policy, resource budget and authentication surface. Defer. |
| Separate admin socket or new RESP command | Can define an admin trust boundary | New deployment and authorization contract, or new command metadata. Defer. |
| Extend bare INFO or existing sections | Familiar client discovery | Alters accepted golden replies and client assumptions. Use the explicit additional INFO selector with fixed schema. |
| Fixed atomics vs. dynamic registry, per-key labels or synchronized snapshots | Bounded memory, cheap collection, progress under contention | Independent fields can represent different instants. Specify that limitation and test quiescent identities. Coherent global snapshots and histograms are deferred. |

## Consequences and review gates

The proposed interface is available to every authorized client, including
unauthenticated loopback clients when authentication is disabled. It exposes
aggregate activity only. Operators requiring isolation must use the existing
security boundary. A separate role or network endpoint needs fresh review.
Counters reset on restart, and the interface makes no promise of liveness
under total connection saturation, scheduler failure or process exit.
Observability is not a source of truth for AOF acceptance or repair.

The design adds no production dependencies. Any development-only fuzz tool
and its versions, dependencies, licenses and isolation require review before
introduction. No public storage, owner or fault-injection API is required.

[ADR-001](001-command-boundaries.md) through
[ADR-008](008-memory-accounting-and-eviction.md) remain authoritative for
accepted subsystem semantics. ENG-001 stays closed within M4. M7 leaves
EXP-002 historical FAIL and outstanding host qualification in place. No
benchmark, readiness rehearsal, power-loss qualification or primary
experimental work is authorized by this decision.

Follow the [M7 implementation gates](../ROADMAP.md#m7-reliability-gates) in
order. Each increment requires separate authorization, independent review,
recorded evidence and green CI. M7A changes documentation only.
