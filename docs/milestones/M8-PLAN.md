# M8 — Performance engineering plan (proposal)

## Status and ownership

M8 starts from the merged M7 revision
`29fb7192b312383b793185ede780b4dbf9646f4a` on one milestone branch,
`m8/performance`. [CI #87](https://github.com/yathish-ragav/ferrite-kv/actions/runs/51043966695)
passed on attempt 2 with 478 default Rust tests. Attempt 1 terminated
abnormally; its cause remains open. See [M7 acceptance](M7-ACCEPTANCE.md).
This document proposes a measurement design for review; it does not authorize
a timed campaign, a hardware or system change, or any new dependency.

The objective is a credible, maintainable v1 release with reproducible
measurements, not a target throughput or a claim of Redis equivalence.
Use the [roadmap](../ROADMAP.md), [benchmark contract](../BENCHMARKS.md),
[memory contract](../MEMORY.md) and [persistence contract](../PERSISTENCE.md)
as controlling requirements. Do not change production behavior for a benchmark
until a measured deficiency and its architectural implications are reviewed.

## Primary protocol decision — EXP-003

The compact primary memory-only protocol is defined in the
[EXP-003 methodology](../../benches/experiments/exp-003-final-server/README.md).

It supersedes the provisional primary schedule below: four balanced
paired repetitions of six workload rows, totaling 48 trials.
The original groups A-F remain the broader M8 coverage plan.

The primary study retains the screened native FerriteKV versus Docker
Redis published-loopback configuration. Results characterize these
end-to-end configurations, not isolated storage-engine performance.

Sustained screening and local regression validation have passed.
Primary execution remains conditional on committed source identity,
successful integration CI, explicit execution authorization and host
admission checks.

Uncovered workload rows, shard scaling, TTL and maintenance, DBSIZE,
persistence and idle memory remain separate evaluation obligations.
Historical EXP-002 retains its original failed qualification and open
research disposition.

The formal 48-trial campaign remains incomplete. A separate practical
study completed six independent groups of three paired repetitions at
revision `efa428a2e3afde43a1e77b45caa8fbb9d9a93909`. See the completion
ledger below; this is not formal qualification.

## Two distinct studies

1. **Historical EXP-002 (M2):** preserve the tagged M2 executable source,
   frozen 14-run pilot and FAIL disposition, original schedules, policies,
   evidence, and approvals. Measurement-window instability, thermal
   throttling and cooldown recovery remain unresolved; no primary
   campaign ran. The later development baseline must not substitute for
   the frozen executable. Follow the
   [qualification and return gates](../ROADMAP.md#exp-002-research-obligation)
   and [methodology](../../benches/experiments/exp-002-sharding/METHODOLOGY.md).
   Another qualified host may be required. Do not loosen its thresholds,
   repeat a failed admission until it passes, or enable primary reporting.
2. **Final-server study (proposed EXP-003):** compare the accepted M8
   baseline and explicitly identified treatments on comparable conditions.
   Use a new experiment namespace and manifest; do not relabel results as
   EXP-002 qualification. If a separately scoped constrained study is
   feasible, report its scope and limitations rather than infer general
   superiority. The historical research objective remains open unless its
   own gates pass or is explicitly dispositioned as a release exception.

## M8A — Host feasibility and measurement plan

The operator's 2026-12-22 idle snapshot reported an i5-13500H (16 logical
  CPUs, heterogeneous cores), 15 GiB RAM (9.8 GiB available), no swap,
24 GiB available on the root filesystem, low observed CPU/memory pressure,
and I/O PSI some avg10 0.14%. The `redis-benchmark` command was found;
`redis-server` was not found on PATH. No temperature readings were
returned. These are operator-supplied entry observations, not sustained
qualification, hardware capacity limits, or evidence of a storage bottleneck.

- Prefer a stable, dedicated Linux host. Record CPU model/topology, actual
  CPU affinity and worker counts, RAM/swap, filesystem and storage device,
  thermal sensors and throttle counter availability, frequency and power
  policy, OS/kernel, toolchain, client and Redis version. Use separate build
  and measurement phases and avoid other active workloads. Hosted CI is
  useful for correctness/smoke checks, not automatically a qualified
  performance host.
- Prefer the current laptop only if the predeclared readiness and sustained
  qualification checks pass. Do not alter firmware, cooling, power settings,
  partitions, swap, or hardware without explicit approval and a reversible,
  justified plan. Retain original evidence and avoid removing user data.
- For the **new** study, propose conservative resource guards: at least
  10 GiB available on the selected evidence/data filesystem at entry and
  stop below 8 GiB; at least 4 GiB available RAM at entry and stop below
  2 GiB. Reserve bounded private per-trial data/log storage and a 512 MiB
  per-trial AOF ceiling initially. Never silently continue after a guard
  violation. These are prospective engineering guards, not changes to the
  frozen EXP-002 policy. Verify actual feasibility before authorization.
- Before any timed execution define numeric thermal range, cooldown and
  stability acceptance based on the selected host's accessible observations
  and an independently reviewed policy. Missing required sensor data
  blocks qualification; a quiet idle snapshot is not sufficient. Do not
  bypass the historical temperature/throttle gates. Record all invalid
  trials and their first failure, rather than selectively retaining passes.
- Pin exact commits, release build recipe, lockfile and binary hashes for
  FerriteKV; pin a specific Redis release/build identity and client identity
  after checking compatibility. Use loopback only and synthetic data,
  fresh private directories and supervised orderly process cleanup.
  No installation, timed execution, cloud expenditure or system setting
  change is approved by this plan.

## Proposed final-server matrix

Proposed common dataset: 10,000 preloaded deterministic binary-safe
16-byte keys and 256-byte values. Writes update preloaded keys; record the
actual read-hit fraction, successful replies and final-state oracle.
Use a common workload generator and exactly the same logical key/operation
streams for both servers (record seeds). Validate support with bounded
correctness-only fixtures before collecting timed results. Do not change the
accepted EXP-002 driver; any reuse is identified separately, and additional
driver features belong to the new study.

| Group | Profile | Clients / pipeline | Comparisons |
| --- | --- | --- | --- |
| A | GET-only, SET-only, 95/5 GET/SET | 1, 16 clients / 1 | FerriteKV default 16 shards vs Redis; no persistence |
| B | GET-only, SET-only, 95/5 GET/SET | 16 clients / 16 | Same comparison, pipelining isolated |
| C | GET-only and 95/5 GET/SET | 16 clients / 1 | FerriteKV 1, 4, 16, 64 shards with one build; preserve randomized routing |
| D | 95/5 GET/logical-write with SET followed by EXPIRE (matched no-expiry control) | 16 clients / 1 | Fresh stores; record TTL settings, actual hits/expiry; compare common supported semantics |
| E | SET-only (overwrite) | 1 and 16 clients / 1 | Persistence disabled, everysec, always; separate RDB/AOF settings and document guarantees |
| F | Empty and populated idle, plus bounded maintenance and DBSIZE probes | Fixed dataset/client settings; separate diagnostic rows | Memory overhead, all-shard contention and maintenance progress; compare appropriate FerriteKV shard counts |

These are proposed finite comparison groups, not claims of covered
performance. Establish a final exact schedule and resource budgets before
execution. Distinguish sequential and concurrent comparisons; avoid
duplicating identical group-A and group-C settings. If a row is unsupported,
state the reason and preserve it in the coverage ledger rather than silently
substituting a different operation or configuration.

For baseline timing propose 5 s warm-up, 10 s measurement, a minimum 5 s
cooldown plus the approved readiness condition, and five balanced matched
repetitions with fresh instances per row. These parameters require a separate
bounded pilot and prospective review. If a resource or correctness guard
fires or a window is incomplete, mark the trial invalid; do not silently
shorten the window or reuse warm-up data. Freeze the chosen parameters before
primary measurement. For any change following a pilot, version the plan
and do not include pilot observations in final estimates.

## Comparability and measurement boundaries

- Use release builds; common client, commands, payload, seeds, connection
  count, pipeline depth, run order policy and CPU/host conditions. Verify
  effective startup settings. Disclose intentional server differences,
  including runtime threads, Redis version and server I/O thread settings.
  Do not conceal differing resource usage or disable baseline features
  that would make the comparison misleading.
- Use loopback, no authentication (explicitly disclosed) for the baseline,
  no memory eviction/ceiling, and disable Redis snapshotting and AOF when
  comparing memory-only workloads. Test appropriate authenticated
  correctness separately; do not extrapolate unauthenticated results.
- For persistent comparisons document FerriteKV AOF format and every
  policy; select comparable Redis AOF configurations (including rewrite
  and snapshot behavior), disclose differences in acknowledgement/fsync
  and on-disk format, and compare only documented semantics. Use the same
  filesystem and synthetic data with fresh private directories; do not
  equate process crash recovery with physical power-loss durability.
- Measure successful replies per measurement second, failures/rejections,
  completed command counts, latency p50/p95/p99 with measurement boundary,
  elapsed warm-up/window/cooldown, CPU and sampled/peak RSS where available,
  disk writes and resource observations. Define pipeline latency as batch
  round-trip unless valid per-command timing is measured independently.
  Do not label batch latency as per-command p99.
- For memory, record empty and populated RSS separately, logical payload
  (key and value bytes), configured nominal charge and applicable limits,
  key count and allocator/OS limits of measurement. Do not call a logical
  budget an RSS limit. Report sampled peaks as sampled.
- Diagnose DBSIZE and expiration/maintenance separately from primary
  throughput. Observe latency distributions and progress under controlled
  load and quiescent checks. Optimize only if a repeatable deficiency
  exists; preserve linearization, expiration, admission, ordering,
  persistence and lifecycle contracts. A treatment must be compared
  against the original baseline using the same frozen measurement design.

## Evidence and acceptance

For every trial preserve a manifest with source and binary identities,
software/hardware, actual settings, schedule row/repetition/seed, start/end,
correctness checks, counts, measurements, resource observations, exit and
cleanup status. Publish raw synthetic measurement records and scripts only
after privacy/provenance review. Do not expose private paths or credentials.
Summarize per-run values, median and variability (range and labeled
quartiles where statistical support warrants); include failed, incomplete
and unavailable rows. Provide an exact reproduction procedure and distinguish
sampled data, hypotheses, measured findings and limitations.

| Gate | Completion condition |
| --- | --- |
| M8A | Review exact baseline; disposition M7 integration recurrence honestly; approve host feasibility, matrix, measurement boundaries, budgets and evidence plan. No timed execution. |
| M8B | Correctness-only client/driver verification, separate qualified pilot, then explicitly authorized fixed schedule. Retain raw results, invalid trials and source identities. No benchmark claims without evidence. |
| M8C | Reproduce and analyze results, review any quantified optimization and focused regressions, retain ordinary repository CI checks, reconcile all scope and failure evidence. Report the original EXP-002 disposition separately. |
| M9 | Verify release functional evidence, known limitations, installation/demo, professional README, reproducible benchmark tables/charts and raw artifacts, license and release identification. Explicitly disposition any unfinished research requirement rather than silently treating it as met. |

Non-goals: architecture rewrite, Redis feature parity, additional networking
exposure, production-readiness claims, universal performance superiority,
or changing thresholds to produce preferred scores. Keep one M8 branch;
do not create additional review branches without a demonstrated need.

### Controlled placement revision

The original unrestricted primary attempt failed. The paired diagnostic supports
server CPUs 0–3 and driver CPUs 4–7 for both engines. Screen all six rows before
one revised primary attempt; preserve historical failures and unchanged gates.


## M8C completion ledger

The practical study contains 36 completed trials and 112,114,878 measured
operations. The interrupted B06 attempt contains four additional trials
and is excluded from those totals. B05 contains one variable FerriteKV
trial; retain it. Evidence archive SHA-256:
`a2c6cfe72c5a3754fe89b0132b460346a03e3e0c894aceb9e94019f93ba8a7c6`.
Source archive SHA-256:
`be7cbfc86baa1a7b37a42ea37c147a7b4edca3e7f29ead46543ac08ab1f57109`.
These totals are reconciled from the archived result records; they do not
constitute independent reproduction or formal qualification.

| Obligation | Disposition |
| --- | --- |
| A: GET and SET, 1 and 16 clients; mixed, 16 clients | Practical B01-B05 collected |
| A: mixed, 1 client | Unmeasured; deferred by owner (see acceptance record) |
| B: mixed, pipeline 16 | Practical B06 collected |
| B: pure GET and SET, pipeline 16 | Unmeasured; deferred by owner (see acceptance record) |
| C: 1, 4, 16, 64 shards, GET and mixed | Descriptive study collected at dcece42; 24 trials, 90,144,940 operations, 384 late; one variable trial retained |
| D: TTL workload | Descriptive study collected; 16 clients, three repetitions per configuration |
| E: disabled, everysec, always, 1 and 16 clients | Descriptive study collected; three repetitions per configuration |
| E: never policy | Additional descriptive coverage collected |
| F: empty/populated RSS, DBSIZE, maintenance | Descriptive study collected; three repetitions per configuration |
| EXP-001 | Historical only; not final-server performance |
| EXP-002 | Historical FAIL; primary disabled; research deferred by owner |
| EXP-003 formal | Incomplete; research deferred by owner |
| CI and release regression | Local regression passed; CI green reported by owner; see [acceptance record](M8-ACCEPTANCE.md) |

Preserve `m2/command-storage` and accepted revision
`0e6d5e2806be757d7288cc1ae6f7df31086f86d7`; verify remote references
and accepted tags without changing them. Final-server shard scaling cannot
qualify the frozen M2 study. Keep the original policies and artifacts.

Secondary execution requires a reviewed exact schedule, correctness oracle,
resource budgets and admission checks. In particular, enforce a finite AOF
write budget including preload, warmup, in-flight writes and framing.
No timed execution is authorized by this ledger. Do not change production
semantics or historical experiment thresholds. Before release reconcile all
rows, verify CI, document explicit operator-approved exceptions, and review
public artifacts for private paths and sensitive data.

## M8C.3 design constraints (before implementation)

- SET options including EX are deliberately unsupported. Use SET followed by
  EXPIRE on the same connection, checking both replies. This is not atomic.
  Report logical actions/s and wire commands/s separately; count GET hits and
  misses separately. Do not directly compare these rates with B05 as identical
  workloads. Use disjoint client key ownership and matched no-expiry controls.
- Use INFO reliability for resident_entries, resident_payload_bytes,
  resident_charge_bytes, expired_removed_total and maintenance_removed_total.
  Distinguish physical residency from logical visibility and allocator RSS.
- For maintenance, use a separate expiring cohort not accessed by load clients.
  Observe counters without GET, TTL or DBSIZE on that cohort until the cleanup
  observation ends. Verify exact absence and persistent sentinel values afterward.
- For DBSIZE, use a fixed-cardinality persistent cohort and a long-lived volatile
  cohort with no deadline crossing during measurement; verify every count.
  Compare idle and concurrent overwrite-only load, keeping counts invariant.
- Record empty and populated RSS with the same executable, fresh stores and
  fixed dataset; report sampled RSS separately from logical charge and payload.
- Retain 16 default shards. Keep existing admission, identity, resource and
  correctness guards; preserve all failed evidence. Exact schedules, time and
  memory budgets, oracle tests and live smoke validation remain prerequisites
  to timed execution. This design note does not authorize timed execution.


## M8C.3 descriptive execution results

The secondary campaign completed 24 trials across eight configurations,
with three repetitions per configuration. Timed throughput windows
were five seconds. RSS and maintenance used their fixed procedures.

The campaign recorded 1,899,473 timed logical actions and 1,003,258
background writes. These are distinct accounting categories.

| Workload | Median actions/s | Median p99 (us) |
| --- | ---: | ---: |
| Persistent DBSIZE | 60180.6 | 32.764 |
| Volatile DBSIZE | 2043.8 | 605.481 |
| Concurrent persistent DBSIZE | 6396.8 | 404.935 |
| Concurrent volatile DBSIZE | 2046.4 | 698.123 |
| No TTL, 16 clients | 28395.0 | 1597.072 |
| TTL, 16 clients | 27755.8 | 1682.440 |

Median empty RSS was 3.75 MiB, populated RSS 9.75 MiB,
and paired incremental RSS 5.875 MiB for 10,000 keys.
Logical payload was 2,720,000 bytes and nominal internal charge
was 5,280,000 bytes.

All 384 targeted expirations were reclaimed during concurrent
writer activity across three maintenance trials.

Archive verification matched all 288 archived source files.
Initial and final fingerprint manifests were identical.
The 279 runtime resource observations recorded a maximum
temperature of 66 C, zero throttle counters, minimum available
RAM of 11.48 GiB and minimum available disk of 17.32 GiB.

Source archive SHA-256:
`90fce3bf7cc588074e7c6e2f46f470b5ed2274e12079eafdf5ae8a93d29f8753`.

Evidence archive SHA-256:
`912c714dc002dfe0f316a422feccfa6bda13d4d996f9c49481f848f9a1108855`.

Limitations: descriptive Python-driven measurements, three repetitions,
non-atomic SET followed by EXPIRE, incomplete counterbalancing,
different achieved background write rates, sampled rather than peak RSS,
and no independent verification of the compiled binary.
The concurrent volatile cohort lacks a separate exhaustive TTL check.
Dedicated supervisor lifecycle tests remain incomplete.

These results do not constitute formal EXP-003 qualification.
Preserve historical failures and outstanding release dispositions.


## M8C.4 descriptive execution results

The persistence campaign completed 24 trials across eight configurations.
All 18 persistent trials passed exact graceful-recovery verification.

The campaign recorded 1,878,430 measured writes and 199 late writes.
Both always configurations exceeded the descriptive variability threshold.
All repetitions and earlier failed smoke evidence remain preserved.

See [persistence characterization](../PERSISTENCE-BENCHMARKS.md)
for results, methodology, resource observations and archive identities.

The EXP-003 Python suite subsequently passed 75 tests in normal and
optimized modes. Benchmark helper imports were cleaned after measurement;
the measured source archive remains preserved.

## M8C.5 consolidated characterization

The four descriptive campaigns contain 108 completed trials.
See the [final-server performance report](../FINAL-PERFORMANCE.md).

Data collection is complete for the practical descriptive study.
Formal qualification remains incomplete. Unmeasured matrix rows,
historical failures and remaining supervisor test limitations require
explicit disposition before release.

No additional timed execution is authorized by this documentation.
