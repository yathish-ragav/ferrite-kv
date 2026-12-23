# FerriteKV engineering roadmap

## Baseline and project objective

FerriteKV targets a small, single-node, concurrent RESP2-compatible server
with bounded resource behavior, expiration, persistence and recovery,
security controls, approximate LRU eviction, and reproducible performance
evidence. It is an engineering portfolio project and a platform for potential
systems research, not a claim of Redis parity or production readiness.

M3 functional acceptance was followed by integration into
`main` at `2e3137b9896766d56666daa277317439b27a022f`. The accepted baseline tags
identify verified implementations, not production releases:

- [M2 functional baseline](https://github.com/yathish-ragav/ferrite-kv/tree/m2-functional-baseline)
  — `0e6d5e2806be757d7288cc1ae6f7df31086f86d7`.
- [M3 functional baseline](https://github.com/yathish-ragav/ferrite-kv/tree/m3-functional-baseline)
  — `7a0fafbaf546cdca7d5f881565f1068166f464aa`.
- [M4 functional baseline](https://github.com/yathish-ragav/ferrite-kv/tree/m4-functional-baseline)
  — `4f33febbbb1bde732079d49848c3adeb872bc8f4`.
- [M5 functional baseline](https://github.com/yathish-ragav/ferrite-kv/tree/m5-functional-baseline)
  — `4a3c151dfcdab0a197749800f52c2138bb9acdf6`.
- [M6 functional baseline](https://github.com/yathish-ragav/ferrite-kv/tree/m6-functional-baseline)
  — `89883ad1078beccf5d47a49a334bb5b6cb4e186d`.

The [M2 acceptance](milestones/M2-ACCEPTANCE.md) and
[M3 acceptance](milestones/M3-ACCEPTANCE.md) records retain their original
scope and evidence. M4A architecture was independently accepted at
`7295d7ca253d19cf8d71193af7cabdbb22eee612` with green CI.
[M4 acceptance](milestones/M4-ACCEPTANCE.md) records 291 default Rust
tests. M5A starts on `m5/security` at the M4 merge into `main`,
`0c8a6c17224c859d29ae87d77af77c9b50869baa`
([green CI run #51](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50485638865)).
The merge and M4 functional tag identify different revisions. M5A passed
independent architectural review and CI #52 at
`c104f65abbc794d611070b32611910af2db6b0f3`. M5B dependency review passed
independently. M5B passed independent engineering review and CI #53 at
`c0ad8f3b44fd5efab9a397a8971d92ebfd0ffeab` with 321 passing default Rust
tests. M5C passed independent engineering review and CI #54 at
`30dc1522a50430e9865f87e8571fb484c92c586a` with 326 default Rust tests.
M5D is accepted at `7bf3088380cde76dde99f31872c8a5d8f9155bf9` with
[CI #55](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50522708522)
and 342 default Rust tests. [M5E](milestones/M5-ACCEPTANCE.md) passed independent engineering
review and [CI #56](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50593481906) at `4a3c151dfcdab0a197749800f52c2138bb9acdf6` with 344 default Rust tests.
M5 is functionally accepted. External deployment remains unqualified.

## Milestones and acceptance gates

Maintain the existing v1 milestone numbering. Detailed sub-increments
are defined and reviewed before implementation, not preapproved here.

| Milestone | State | Required outcome |
| --- | --- | --- |
| M0 — Specification/setup | Complete | Architecture, protocol, security, persistence design and CI established |
| M1 — RESP/TCP | Functionally accepted | Bounded binary-safe framing, ordered pipelines, TCP resource controls and lifecycle |
| M2 — Command engine/storage | Functionally accepted | Typed commands, fixed shards, atomic mutations, bounded resident admission and concurrency verification |
| M3 — Concurrency/TTL | Functionally accepted | Clock policy, exact expiration visibility/accounting, bounded maintenance, integrated and differential verification |
| M4 — Persistence | Functionally accepted | Canonical AOF, mutation ordering, durability modes, safe recovery and recovery tests |
| M5 — Security | [Functionally accepted](milestones/M5-ACCEPTANCE.md) | AUTH, per-connection authorization, restricted binding, safe operational commands, resource and dependency review |
| M6 — Memory management | [Functionally accepted](milestones/M6-ACCEPTANCE.md) | Configurable approximate memory accounting, per-shard budget policy, sampled LRU eviction with tested bounds |
| M7 — Reliability | [Functionally accepted and merged](milestones/M7-ACCEPTANCE.md); main CI passed on attempt 2, first failure remains open | [Reliability and observability contract](RELIABILITY.md), malformed-input and parser verification, fault and crash boundaries, supervised lifecycle, bounded diagnostics and integrated acceptance |
| M8 — Performance | [Descriptive measurement collection complete](FINAL-PERFORMANCE.md); formal qualification open | Qualified, reproducible workload and optimization comparisons; fair Redis comparisons; documented limits and negative results |
| M9 — Documentation/release | Planned | Complete v1 contract, evidence, usage, license/security, demo and release acceptance |

Basic logging already exists. M7A proposes bounded operational metrics
for diagnosis and verification, subject to independent review.
Security-sensitive design and fault tests must begin when their affected subsystem is introduced,
not wait for the numbered final review.

## Engineering obligations

| Obligation | Current disposition | Closure requirement |
| --- | --- | --- |
| ENG-001 / ADR-006 | Closed within M4 scope | [M4F acceptance evidence](milestones/M4-ACCEPTANCE.md); independent review and green CI |
| EXP-002 host qualification | Open; historical FAIL | Independently reviewed, genuinely qualified host and explicit operator approval; see next section |
| M3 clock and recovery interaction | Accepted through M4F | Absolute deadlines, durable floors, rollback and unavailable clocks verified within contract |
| Logical payload versus actual memory | Current admission deliberately not RSS enforcement | M6 accounting/eviction contract, tests, and measured overhead under controlled conditions |
| Slow all-shard DBSIZE and maintenance starvation | Documented limitation | Preserve correctness, measure contention and latency in M8; optimize only with evidence |
| Compatibility, security and reliability | Remaining v1 scope | Close at relevant implementation and final acceptance gates |
| M6F intermittent observations | Historical causes unresolved; residual uncertainty explicitly accepted within the tested functional scope | [Evidence-driven investigation](RELIABILITY.md#retained-m6f-intermittent-observations), deterministic regressions for findings and independent disposition |
| Final performance and release | Not established | Reproducible measurements and complete release evidence; no unsupported performance claims |

### M4 entry gate — persistence architecture

The accepted [persistence contract](PERSISTENCE.md#open-question-for-adr-006)
and [implementation gates](PERSISTENCE.md#review-and-implementation-sequence)
address the validate → append → apply → reply sequence. The shared
in-memory SET path checks admission twice and can lose capacity between
checks. The persistent owner prepares and reserves the transition under
exclusive access before append and retains it through application.

The accepted M4A design covers the following areas.

- Accepted mutation ordering, admission and fallible allocation across the
  append boundary. An ultimately rejected write must not be logged as an
  accepted mutation.
- Linearization and read visibility, including concurrent mutation ordering
  and multi-key commands.
- Ownership of an accepted mutation after client cancellation, shutdown or
  lost replies. No synchronous storage lock across asynchronous I/O.
- Bounded record framing and canonical operations, integrity checks and
  short writes; distinguish incomplete tails from corrupted complete records.
- Absolute expiration deadlines and replay of accepted versions before
  exposing the recovered database, including clock rollback and failure.
- File ownership, file permissions, bounded writer admission, I/O errors,
  ambiguous append outcomes and fail-closed behavior.
- Exact acknowledgement semantics for `always`, `everysec` and `never`,
  including operating-system, filesystem and hardware limitations.
- Future eviction compatibility. AOF replay must reproduce committed
  removals as well as accepted writes; do not depend on nondeterministic
  eviction or expiration timing to reconstruct durable state.

ADR-006 and the persistence contract passed independent M4A review.
M4B passed independent review and CI at
`310c3b0c9fc3e8321bd5bd9c096880bbecfcdec4`. M4C private storage transitions
and bounded semantic replay passed independent review and CI at
`4e8dcf6b7d9442b4f8303475e9f8d89a7cbac432`.
[M4D](PERSISTENCE.md#m4d-file-owner) passed independent review at
`6fd33993db86654ff8962f9b740b0636e32b0520`. The accepted baseline includes
the ext4 CI correction at `3913d1f711c1d55d6a6f28d5a550151141312321`
and green run #46. [M4E](PERSISTENCE.md#m4e-runtime-integration) passed
independent review and CI at `031debfea0b3fa222672174312431d612b7d9d27`
(run #47). [M4F](milestones/M4-ACCEPTANCE.md) passed independent review
and green CI run #48. M4 is functionally accepted and ENG-001 is closed
within the defined persistence contract. Concurrency and memory trade-offs remain
subject to measured evaluation.

AOF compaction and rotation remain outside v1 scope. Account for unbounded
file growth, disk exhaustion and operational limitations in the design.

### M5 security gates

The [security contract](SECURITY.md#proposed-m5-contract) and
[ADR-007](adr/007-authentication-and-authorization.md) were accepted in M5A.
M5A was design only. M5B through M5E are accepted. Integrated evidence is
recorded in the [acceptance record](milestones/M5-ACCEPTANCE.md).
**M5B through M5E each require separate authorization**
after acceptance of the preceding increment. Each gate requires a scoped
diff, recorded verification, independent review and green GitHub Actions
for the reviewed revision. Run the [repository checks](../AGENTS.md)
and retain the accepted suites. For implementation increments, add
regressions and update the affected contracts and user documentation.
The identifiers below refer to the
[deterministic regression matrix](SECURITY.md#deterministic-regression-matrix).

| Increment | Proposed scope | Acceptance evidence |
| --- | --- | --- |
| M5A · Architecture | Threat model, credential handling, one connection gate, exposure rules, Redis 6.0.16 compatibility and test plan | Check baseline identities, source paths, client evidence, contract consistency, links, anchors and whitespace. Review deliberate differences and unresolved choices. Only the security document, roadmap and ADR change. No runtime, dependency or exposure change. |
| M5B · Loopback authentication | Approved dependency proposal recorded in SECURITY.md. Implement bounded secret loading, redaction, per-socket AUTH and QUIT, pending budgets and the common gate together for both backends. | S1–S11 for available commands, loopback-only S13 and AUTH/QUIT portion of S14. Require zero unauthorized executor or FIFO access, no file effects on invalid security settings and no credential leakage. Never ship an accepted password setting without enforcement. |
| M5C · Operational commands | Implement only the specified INFO, COMMAND and CONFIG GET subset. Keep every listener loopback-only. | S3, S5–S8 and S10–S12 including all metadata, updated response budgets and S14 client fixtures. Preserve disabled-mode behavior and reject runtime configuration writes. |
| M5D · Exposure policy | Independently review deployment assumptions before enabling the explicit opt-in for eligible addresses. Couple actual-address checks to the authenticated serving path. | Full S13 plus S1–S3, S9–S11 across both startup paths. Prove fail-closed defaults, legacy listener restrictions and safe post-recovery failures. Require isolation guidance and a separate decision on any unverified external path. If unresolved, keep loopback-only and the gate open. |
| M5E · Integrated verification | Reconcile the threat model, dependency and unsafe-code review, operators' guidance and implemented behavior. | Repeat S1–S14 on the integrated revision with memory and every AOF policy where applicable. Record inventories, exact versions, redacted evidence, intentional Redis differences, failures and residual risks. Confirm M2–M4 invariants and require independent functional acceptance. |

No gate changes [ADR-006](adr/006-persistence-ordering.md), reopens ENG-001
or authorizes performance work. Client compatibility checks use bounded
correctness fixtures. EXP-002 historical FAIL, frozen evidence and disabled
primary execution and reporting remain unchanged.

### M6 memory management gates

M6A starts on `m6/memory-management` at the M5 merge into `main`,
`566525d571be642a6f1e7ca71b86d94208635e7c` (main CI #59 passed).
The M5 functional tag and its 344 accepted default Rust tests remain the
functional baseline. [ADR-008](adr/008-memory-accounting-and-eviction.md)
and the [memory management contract](MEMORY.md) define the accepted design
and [deterministic acceptance matrix](MEMORY.md#deterministic-acceptance-matrix).
M6A was independently accepted at
`94492c768c55cdb8bba4e57ca8b5eac5a818b78c` with GitHub Actions #60.
M6B passed independent engineering review and GitHub Actions #61 at
`5c884c67159668798ce7785d816d28bc6aa9f617` with 355 default Rust tests.
M6C passed independent engineering review and GitHub Actions #62 at
`7495add9e1741dd32e35cdc42909d69732147cab` with 366 default Rust tests.
M6D passed independent engineering review and
[GitHub Actions #63](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50606009912) at
`29641061e51050d02022a0b3cd324efe4707943a` with 389 default Rust tests.
M6E passed independent engineering review and
[GitHub Actions #64](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50622201164) at
`aeb769ec59278b8b4e3106344f68f60e3f29075d` with 405 default Rust tests.
[M6F integrated verification](milestones/M6-ACCEPTANCE.md) records the
corrected 413-test host suite, seven ownership-lock regressions, 16
correctness campaigns and ten authentication/client configurations.
Both intermittent failure observations and unresolved exact schedules
remain recorded for M7 reliability review. M6F passed final independent
engineering review and [CI #65](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50627831826) at
`89883ad1078beccf5d47a49a334bb5b6cb4e186d`. M6 is functionally accepted;
remaining reliability and research obligations retain their separate gates.
M6B–M6F each require separate authorization after acceptance of the preceding
increment, scoped diff, repository checks, recorded evidence, independent
engineering review and green CI for the reviewed revision.

| Increment | Proposed scope | Required evidence |
| --- | --- | --- |
| M6A · Architecture | Accounting, budget and skew policy, recency and bounded sampling, atomic transitions, versioned AOF and recovery, configuration and test plan | Baseline identity and ancestry, live remote main, source review, links, anchors, arithmetic, contract consistency and whitespace. No Rust implementation or test rerun. |
| M6B · Accounting and index | Shared local/global charge primitives, optional noeviction ceiling in private and shared storage, recency and dense index primitives tested internally. No enabled eviction or executable selector. | M6-01–04 for available primitives, preserve all removal paths and disabled behavior, allocation and reverse-index invariants. |
| M6C · Versioned codec | Format-2 canonical effect, framing, prefix and structural validation. Keep legacy APIs working and format 1 fixtures identical. No serving or repair changes. | M6-08 golden bytes, corruption, bounds and partial-tail checks independent of runtime. |
| M6D · Atomic storage and semantic replay | Use B/C primitives for bounded local planning, recency, exclusive composite transition and v2 historical replay. No executable opt-in or durable file writer enabled yet. | Full M6-01–07 and M6-09, including independent model, failure injection, cancellation, topology changes and pure replay. |
| M6E · File owner and runtime | Versioned initialization/reopen, exact effect append/apply, explicit repair, durability and startup settings on both backends after security preflight. Enable sampled LRU only with complete storage and persistence contracts. | M6-10–12, selected integrated M6-01–09, real files and real loopback, crash/restart, static errors, disabled baseline and security. |
| M6F · Integrated acceptance | Repeat the integrated correctness and fault matrix, reconcile evidence and document operation, limits and remaining risks. | M6-01–13, full accepted suite inventory, compatibility verification and independent review. |

M6 keeps ENG-001 closed within M4 and extends its future-eviction contract
through a separately reviewed format. EXP-002 historical FAIL and outstanding
host qualification remain unchanged. No timed benchmarks, readiness
rehearsals, primary experiment execution or M7 work belongs to these gates.

### M7 reliability gates

M7A starts on `m7/reliability` at the M6 merge into `main`,
`384f25003adcfd3dbe704e2469a9069956c682ad`.
[CI #68](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50629131646)
passed on that exact main push, with 413 default Rust test passes. The M6
functional tag (`89883ad1078beccf5d47a49a334bb5b6cb4e186d`) is its ancestor.
The [accepted ADR-009](adr/009-reliability-and-observability.md) and
[reliability contract](RELIABILITY.md) passed independent M7A review at
`90cdd44ea6428bac5f6262c0ca933874a91f7e3a` with exact-commit
[CI #69](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50632942264).
M7B–M7G each require separate authorization after the preceding gate, a
scoped diff, appropriate regression tests, all repository checks, exact
revision evidence, independent engineering review and green CI. Preserve
all 413 baseline test names and assertions, or document a reviewed stronger
replacement with an explicit mapping. No retries or expanded timeout merely
to turn a failure green. Newly exposed defects belong to the owning subsystem
and must be resolved within separately reviewed scope before dependent gates.

| Increment | Scope and dependency | Acceptance evidence |
| --- | --- | --- |
| M7A · Architecture | Design only. Examine the accepted code, tests, ADRs, CI and M6F preserved observations. Review proposed INFO access/semantics, metrics budget, failure/lifecycle policy, fuzz tooling approach and sequencing. | R1. Verify baseline/ref identity and ancestry, source and document links, contract consistency, whitespace, no runtime/test/CI/dependency/tag/experimental changes. No redundant Rust suite execution. Stop for independent review. |
| M7B · Test infrastructure and historical investigation | First establish causal diagnostics, bounded child handshakes and cleanup, and the evidence plan for Busy and WouldBlock. Preserve genuine SIGKILL tests and exact byte/reply assertions. Correct any proven regression at its originating boundary with review. | R2–R4. Retain original and new failure evidence, bounded diagnostic repetition and normal concurrency. A new unexplained default-suite failure blocks progress. An unresolved historical schedule requires explicit review and remains tracked. |
| M7C · Parser robustness | Deterministic malformed streams and independent encoder/decoder oracles, loopback integration and separately reviewed development-only coverage-guided targets and corpus. | R5–R7. Preserve accepted limits, ordering, terminal behavior and authentication. Execute bounded corpus/fuzz campaigns with provenance, promote findings to default regressions. Tooling approval precedes any dependency, toolchain or CI addition. |
| M7D · Fault and recovery boundaries | Extend existing private hooks and test controls only for missing file, process, composite and repair boundaries. Depend on M7B harness. | R8–R10. Both formats, all applicable policies, injected faults, genuine kills and independent offline damage copies. Reconcile exact state, prefix, marker, error and repair evidence. Preserve ENG-001 and ADR-008 ordering. |
| M7E · Runtime lifecycle | Supervise essential failure paths, cancellation, readiness, admission, owner progress and healthy/fatal drain. Reuse existing watchdog/FIFO. Do not add a replacement owner. | R11–R13. Controlled stage races, real TCP and subprocess exits, persistent reopen, in-memory cancel/commit boundary, bounded failure policy and resource release. |
| M7F · Observability | Implement the reviewed bounded schema and explicit authorized INFO selector only after lifecycle transitions and fault oracles are established. Update affected protocol/security/operator guidance. | R14–R16. Exact metric event deltas and wire bytes, privacy, saturation, sizing, contention and failure isolation. All existing metadata and backend behavior retained. No new public network endpoint. |
| M7G · Integrated reliability acceptance | Complete all applicable configuration and failure tuples, preserve accepted suites and bounded client correctness fixtures. Reconcile artifacts, operator documentation, limitations and outstanding observations. | R2–R17 and independent review. Full ordinary-parallel suite, exact inventory and green CI. Recorded coverage and residual risks. No benchmark or host qualification. |

The independent M7D sequencing decision authorizes R8–R10 implementation
from the accepted 430-test deterministic M7C checkpoint at
`21b36df1dcd7a752878af7116843afb5450caa92` (green CI #71). The outstanding
M7C coverage-guided acceptance gate is deferred in sequence and remains
required for integrated M7 acceptance. M7D received independent acceptance
at `b72171fa029ba342223c8cb7c19cbb272bd97964` with 438 default tests,
294 verified process-crash scenarios and
[CI #72](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50812672151)
completed successfully. See the [M7D review record](milestones/M7D-REVIEW.md).
M7E received independent functional acceptance for R11–R13 after
[CI #73](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50847951463) passed all 452 default Rust tests, including the retained
M7D crash matrix. Local readiness failures remain preserved and their exact
cause is unresolved. Independent-host verification is the acceptance basis,
not local host qualification. See the [M7E review record](milestones/M7E-REVIEW.md).
M7F received separate authorization at `32caf43be0c4e52f81f77ea694ba065d3c4dc25c`
(accepted CI #74, `50850630446`, 452 default tests). M7F received independent functional acceptance for R14–R16 after
[CI #75](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50896072576) passed all 473 default Rust tests.
M7G entered at `6a6d7eeecd088cd555bc7399cfb8735de1b8b308` with
accepted [CI #76](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50899195270).
The [M7G review](milestones/M7G-REVIEW.md) records five locally passing
focused regressions, all 36 common configuration tuples, 44 invalid-startup
rejections, 60 common persistent reopens and an exact 478-test inventory
retaining all 473 entry names. Independent M7G review is complete.
[CI #77](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50908700254) passed all 478 default Rust tests,
Clippy and release compilation. The remaining M7C verification and residual-uncertainty disposition are recorded in [M7 acceptance](milestones/M7-ACCEPTANCE.md). Integration into `main` and CI #87 attempt 2 are complete; the initial abnormal exit remains an unresolved observation, as recorded in [M7 acceptance](milestones/M7-ACCEPTANCE.md).

#### Deterministic M7 acceptance matrix

Use the exact [configuration tuples and oracles](RELIABILITY.md#integrated-matrix-and-regression-ownership).
Record per-row case identifiers, source revision, existing/new test names,
configuration, actual outcomes, any unexercised combination and evidence
identity. R1 is accepted. Implementation rows require independent review and
revision-specific CI. The [M7B review record](milestones/M7B-REVIEW.md)
records accepted R2–R4 implementation, successful supported-host verification and preserved historical failure evidence. The [M7C review record](milestones/M7C-REVIEW.md) records deterministic R5–R7 evidence; the final hosted verification and disposition are recorded in [M7 acceptance](milestones/M7-ACCEPTANCE.md).

| ID | Required deterministic verification | Acceptance oracle |
| --- | --- | --- |
| R1 Entry and architectural contract | Check branch, expected HEAD and main CI, annotated tags and ordered ancestry, M6 acceptance and both preserved observations. Inspect actual call paths and all affected contracts. | Exact identities and scope verified, references resolve, clean index, docs-only diff, whitespace passes. Both historical observations and research obligations retained. |
| R2 Harness lifecycle | Synthetic child sends ready/control, fragmented or wrong phase, EOF, timeout, excess messages/output or explicit exit. Concurrent children, exceptional parent cleanup, held descriptor, bounded waits. | Exact phase/child status and cause retained, no false readiness or false checkpoint pass. Timeout and cleanup failures fail test, owned children reaped, directories/locks/permits released. Preserve prior crash oracles and internal waits. |
| R3 Busy investigation | Existing seven ownership regressions plus controlled descriptor inheritance/overlap across both formats, checked close/drop/fatal/repair, acquiring PID, actual death with retained FD. Compare corrected and historical mechanism if needed. | Immediate independent exclusion while live and immediate acquire after corrected disposal with retained description. Preserved first failures and causal trace for any recurrence. Exact historical schedule remains open unless proven. |
| R4 WouldBlock investigation | Original composite process cases, typed control handshakes, phase/exit/error diagnostics, isolated and normal parallel repetition per investigation bounds. | Distinguish readiness vs checkpoint, child failure vs timeout, no weak assertions or longer internal waits. All executions report outcomes and causal evidence. Exact historical timeout remains open unless proven. |
| R5 Decoder | Deterministic 10,000 small cases, golden boundary fixtures at each header/argument/bulk/frame edge, binary/truncated/pipelined data and fragmented schedules under normal and pending limits. | Independent oracle, no panic, bounded work/retention, incomplete input retained, exact complete consumption and suffix, terminal errors with no suffix dispatch. |
| R6 Encoder | Deterministic 10,000 bounded structured cases and golden response vectors, including integer bounds, null/empty/binary, CR/LF, size/depth/count edges and late failure with existing output. | Exact independent RESP2 parsing and bytes, transactional output on failure, per-response bounds, no invalid line or unbounded recursion/allocation. |
| R7 Streaming and fuzz | Real loopback malformed and valid suffixes, AUTH transition, deadlines and backpressure in shared and persistent modes. Deterministic seed replay and bounded decoder/encoder fuzz campaigns. | Correct ordering, closure, permit reuse, no forbidden backend effects or privacy leaks. Record seed/version/corpus/artifacts/actual coverage and limits. Every finding gets disposition and deterministic regression. |
| R8 Injected owner/repair faults | For formats 1/2 × always/everysec/never, ordinary effects and v2 composites. Preparation/encode, byte-level write faults, floor/metadata, sync, application, close, repair and recovery-stage faults. | No rejected effect appended, no post-fatal serving or follower, exact surviving prefix/marker/floor, explicit outcomes, checked resource disposal and correct policy barrier. Enforce no v1 composite or never mutation barrier. |
| R9 Actual subprocess kill | Real TCP, both formats × all policies × both auth modes, ordinary effects and v2 composites. Kill before/partial/full append, apply (including v2 partial apply), barrier/release/delivery, recovery and drain boundaries with applicable policy semantics. | Verified reached checkpoint and SIGKILL, surviving bytes independently checked, valid whole record replay or refusal/approved repair, actual client response boundary recorded. Original image preserved, process death is only process-crash evidence. |
| R10 Offline damage and replay | Independent copies at/below/above marker, incomplete/complete malformed records, mismatched format/CRC/sequence/floor/victims, backup/revalidation/truncation failures. Changed restart shard/policy/time and ceilings. | Refuse corruption or missing covered history. Apply only valid surviving effects, exact evidence-gated repair, no append behind damage or resurrection contrary to accepted TTL history. Preserve originals. |
| R11 Recovery before readiness | Invalid preflight, signal at startup/recovery/publication/bind, bad pair, owner allocation/lock failure, post-recovery bind failure, all persistent formats/policies and both backend endpoint checks. | No listener/readiness before completed valid recovery and actual endpoint checks. No invalid-setting side effects. Stop wins observed tie, valid pair reopens after checked disposal. |
| R12 Cancellation and drain | Saturate connections/FIFO, cancel before/after handoff and shared lock/preparation, partial writes and pending auth, signal, parent loss and simultaneous budget/deadline boundary. | No new insertion after cutoff, pre-commit cancellation releases resources, whole shared commit and healthy handed-off FIFO finish, fatal stop discards unstarted work, bounded handler grace/abort/join and checked owner close. |
| R13 Essential failure and watchdog | Unexpected memory maintenance/listener/handler exit, injected accept errors, owner error/panic/lost sender, recovery and barrier stalls, progress/idle/late completion and absolute drain expiry. | Propagate essential failure, classify ordinary socket errors, serving ceases, nonzero process status on fatal/watchdog exit, no detached or replacement writer. No arrival-fed watchdog or extended deadlines. |
| R14 Metric semantics | Deterministic event deltas after quiescence, concurrent independent instances, saturated counters, cancelled guards, rejection/eviction/expiry, handoff/recovery/append/apply/barrier/release/write boundaries. | Exact once-only counters and derived gauges under controlled checkpoints, independent snapshot semantics under concurrency, bounded fixed schema and size/work allocations. No mutation/admission decisions from metrics. |
| R15 Exposure/privacy | Existing golden metadata fixtures plus `INFO reliability` with case, arity, unsupported selectors, pre-auth, disabled auth, authenticated reuse, shutdown, FIFO full, sentinel search and response size extrema. | Legacy replies unchanged, explicit section only after gate, zero store/clock/FIFO/file effects, bounded output, static failure, no input-derived labels/secrets/identities, no new listener/exposure privilege. |
| R16 Collection isolation | Contended locks/owner, saturated FIFO, slow/disconnected scrape, injected formatting failure, failing diagnostic sink, healthy/fatal shutdown. Compare exact state and AOF with ordinary controls. | No new storage lock, await, sink dependency, changed recency, clock sample, record/marker or shutdown delay attributable to collection. Existing timeout/encoder behavior and watchdog independence preserved. |
| R17 Integrated scenario | All 36 valid mode/policy/auth/eviction tuples, invalid combinations, TTL equality and post-expiry, pressure and exact victims, controlled shard contention/restart, pinned Redis correctness/client fixtures and all baseline assertions. | Replies/state/accounting and prefix/marker checked, restarts and fault cases reconcile. Default tests plus reviewed fuzz/corpus results, independent disposition of retained observations, exact-head CI. No performance or hardware durability inference. |

The M7 gates preserve all M1–M6 functional contracts and tags. The proposed
INFO selector is the sole new RESP command-selector extension, subject to
the M7A and M7F review gates described above. ENG-001 remains closed. EXP-002 historical FAIL,
primary execution/reporting restrictions, preserved artifacts and outstanding
host qualification remain in force. M7 acceptance establishes reliability
within the exercised contract and leaves performance/release work separately
authorized.

### EXP-002 research obligation

EXP-002 is a separate research obligation, not an incomplete storage
correctness implementation. The frozen M2 study compares fixed shard counts
with a common executable and otherwise matched conditions. The first
14-run genuine pilot failed its qualification criteria for measurement-window
stability, thermal throttling and cooldown recovery. The historical
result remains FAIL. See the
[experiment methodology](../benches/experiments/exp-002-sharding/METHODOLOGY.md)
and [M2 acceptance record](milestones/M2-ACCEPTANCE.md).

ENG-015 versioned the per-path throttle evaluator and corrected bounded
discovery accounting. ENG-016 added a bounded post-preparation gate and
launch freshness checks, including discovery completeness. These reviewed
engineering improvements preserve historical replay and do not retrospectively
qualify the pilot. Two subsequent non-spawning readiness rehearsals
also failed thermal-range admission; disabling Turbo Boost lowered some
observed temperatures, but did not produce a passing gate. The two
conditions were not a controlled causal experiment. No primary campaign ran.

Do not infer a laptop capacity limit, a storage bottleneck or a winning
shard count from those results. The next research actions are:

1. Preserve the M2 tagged executable source, frozen schedules, versioned
   policies, approval boundaries, raw evidence and failure decision.
2. Revisit host feasibility separately from M4 implementation. Use a
   suitably controlled environment (current host only if it can establish
   genuine readiness; otherwise another suitable host if available).
   Review actual background activity, controls, disk headroom and workload
   feasibility before any additional authorized measurement.
3. Establish a prospectively reviewed readiness and qualification plan.
   Do not relax accepted thresholds after observing their failure,
   repeatedly sample until a pass, silently change the workload, or
   mix later M3/M4 binaries into the frozen M2 study.
4. Require fresh exact-build/plan/policy authorization and independently
   validated qualification evidence. A passive readiness pass alone is
   insufficient. The currently disabled primary execution and public
   primary reporting paths must remain disabled until separately reviewed
   and authorized.
5. If the frozen experiment is infeasible on the available host, retain
   the FAIL result as such. A separate constrained study may be proposed
   with distinct hypotheses, schedule, revisions, admission and limitations;
   it cannot serve as retroactive EXP-002 qualification.

No further speculative benchmark-supervisor changes are required for the
M4 entry gate. Continue functional engineering independently. Reassess
the research obligation at M8 and explicitly at M9; do not mark it complete
without the required evidence. A functional release may not silently be
presented as having fulfilled the frozen v1 measurement objectives.

## Performance and release gates

See the [proposed M8 measurement plan](milestones/M8-PLAN.md) for the entry
baseline, host feasibility gates, separate historical and final-server study
scopes, measurement matrix, and evidence requirements.

M8 needs documented baseline and treatment revisions, comparable Redis
configurations, actual software/hardware identity, balanced and repeated
runs, raw results and limits. Cover GET-heavy, SET-heavy, mixed,
single-client, concurrent, pipelined, TTL and persistence configurations
(disabled, everysec, always) with valid tool compatibility. Respect the
frozen EXP-002 policy and separately scope final-server comparisons.
EXP-001 is a useful historical optimization demonstration, not a
measurement of the final server.

M9 may declare v1 complete only after confirming the required functional,
recovery, security, eviction, reliability and reproducible performance
evidence against the original scope. Keep any remaining limitations and
research exceptions explicit. No production-readiness claim follows
automatically from local correctness tests, and no paper novelty or
general performance superiority is established by this roadmap.

## Repository management

- Keep `main` buildable and reviewed; use scoped milestone branches and pull
  requests, meaningful commits and green CI before acceptance.
- Retain accepted milestone tags and original research artifacts. Do not
  rewrite published history or alter an accepted tag.
- Keep external raw evidence private or publish deliberately reviewed,
  provenance-bound artifacts; never commit credentials, private paths or
  sensitive data.
- Keep engineering docs synchronized with actual functionality. A proposed
  design is not an implemented feature.
- Before each increment read [AGENTS.md](../AGENTS.md), inspect the current
  branch and working tree, test the affected contracts, verify the diff and
  stop for review. Do not use remaining quota as a reason to skip an
  acceptance gate or expand the project beyond v1.
