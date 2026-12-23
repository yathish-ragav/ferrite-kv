# FerriteKV Benchmarks

## Objective

Measure FerriteKV performance reproducibly and compare it with Redis
under documented, comparable workloads.

## Recorded experiments

- [EXP-001 — Impact of TCP_NODELAY on RESP2 PING pipelining throughput](../benches/experiments/exp-001-tcp-nodelay/README.md)
  preserves the historical raw measurements, tested revisions, summary
  statistics, and reproduction script for the loopback `PING` workload.

For EXP-001 reproduction, use the recorded server revisions and clear
`FERRITE_SHARD_COUNT` in the shell that launches the servers, for example
with `unset FERRITE_SHARD_COUNT`. The reproduction script benchmarks an
already-running server. The historical revisions predate the selector.

## Concurrent correctness baseline

Task #013 adds correctness checks against the accepted Task #012 single-lock
server (`98bead6`). Run `cargo test --locked` for the full suite. The filter
`cargo test --locked concurrency::` selects the checker unit tests, controlled
storage histories and concurrent loopback integration tests. Ten repetitions
provide a bounded reliability check. These runs collect no performance data.

The [checker](../src/storage/tests/concurrency/checker.rs) takes an initial
database, both limits, completed storage calls and the quiescent database.
A sequentially consistent atomic counter assigns unique invocation and
completion events immediately around each call. Invocation identifies the
operation. The interval bounds the possible linearization point without
revealing it. If A finishes before B starts, A must precede B. This includes
client program order. Overlapping calls can be placed in either order.

Depth-first search tries each remaining operation with no unplaced
predecessor. An independent ordered byte map models the five operations.
It checks the entire proposed database against the entry and logical byte
limits before accepting a write. Rejection leaves the previous map intact.
Deletion filters the map and counts the change in size. Existence counts
matching arguments, including repeats. A branch survives only if every
reply and the final contents match. The search stops at the first witness
or after all legal candidates fail. Seven calls allow at most 5,040 complete
orders and 13,700 nodes including the root. Oversized inputs, malformed
events, task failures, missing results, timeouts and unexpected reservation
failures fail the test. There is no partial-search success path.

The six hand-written storage histories vary binary value lengths, retain
snapshots across replacement and deletion, race intersecting deletes,
and mix size reads, insertions, overwrites and capacity release. One
`EXISTS` uses key multiplicities 2, 1 and 4 to distinguish all subsets of
three keys. Separate histories isolate each admission ceiling. Synthetic
unit cases exercise both acceptance and rejection, including reads that
are individually plausible but incompatible in one execution.

See [the architecture guide](ARCHITECTURE.md#task-013-concurrency-verification)
for TCP and cancellation coverage. Only completed storage calls enter
the search. Task #014B runs each history with 1, 16 and 64 shards.
`cargo test --locked sharding::` selects the additional focused tests
including controlled key placement and progress with a held shard.
Finite observations give bounded linearizability evidence.
Schedules are not exhaustively explored. Passing tests provide no formal
proof of linearizability, starvation freedom or deadlock freedom.
The tests do not inject allocator failures.

### Task #015 adversarial checks

The fixed-shard baseline was `2cf6368c93a5e52045b9281b156cd8a1d803732c`.
All 144 original test names passed before and after the increment.
The local suite passed 158 tests including 14 additions. The first
sandboxed baseline attempt denied socket creation in 11 tests. The
baseline and final runs used authorized sockets, locked offline dependencies,
Rust 1.100.1 and Tokio 1.54.1.

The [controlled schedules](ARCHITECTURE.md#task-015-adversarial-verification)
use the store's own randomized routing to find keys for selected shards.
Exact candidate bytes can differ between runs. The scripted accounting
workload runs eight rounds per store on 1, 3, 16 and 64 shards with limits
of three entries and 12 bytes. It combines an empty pair, binary payloads,
rejected writes, shrinking and growing replacements and two intersecting
duplicate deletes. Their queue order alternates each round. At five
quiescent points per round the tests compare public DBSIZE, committed
counters and both ceilings with live entries and summed key and value
lengths. They lock shards in order, take accounting last and recompute
placement from the store's byte-slice hash modulo the shard count.

Run from the repository root with a populated Cargo cache, loopback
socket access and GNU `timeout`. Each focused invocation has its own
deadline in addition to the test deadlines.

```bash
set -e
export CARGO_NET_OFFLINE=true
export CARGO_TARGET_DIR="$(mktemp -d)"
timeout 180s cargo test --locked
for filter in concurrency:: sharding:: adversarial:: tcp_shutdown
do
    for run in {1..10}
    do
        timeout 60s cargo test --locked "$filter"
    done
done
```

| Filter | Tests per run | Passed runs | Failures | Timeouts |
| --- | ---: | ---: | ---: | ---: |
| `concurrency::` | 15 | 10 | 0 | 0 |
| `sharding::` | 10 | 10 | 0 | 0 |
| `adversarial::` | 13 | 10 | 0 | 0 |
| `tcp_shutdown` | 3 | 10 | 0 | 0 |

The last filter repeats the original three-case shutdown test and the
two new tests already in `adversarial::`. The concurrent histories sample
runtime schedules. Manual polling establishes specific lock waits but
does not measure how often they occur. Neither campaign covers all
interleavings, proves liveness, measures physical memory or resolves
[ENG-001](PERSISTENCE.md#open-question-for-adr-006). EXP-002 was subsequently
implemented and its first genuine pilot failed qualification; see below.

### Task #016 Redis differential correctness

The [M2 compatibility campaign](../tests/differential/README.md) records
typed RESP2 comparisons against Redis 6.0.16, including three seeded
workloads and full final-state checks per run. It provides command
correctness evidence with no throughput or latency measurements.

### M3 expiration correctness

The [M3 verification](milestones/M3-ACCEPTANCE.md) includes an executable
reclamation and admission regression and a focused Redis 6.0.16 expiration
campaign. Monotonic TTL brackets establish correctness under the observed
conditions. Expiration throughput, command latency, reclamation latency
and the cost of exact live DBSIZE remain unmeasured.

## EXP-002 — Storage synchronization (qualification outstanding)

The accepted Task #010 commit `ee85e02` is the historical single-map
library storage reference. Task #011 (`14d315a`) added typed command
execution. Task #012 (`98bead6`) established the integrated single-lock
TCP path and Task #013 (`48f8bdd`) its concurrency verification checkpoint.
The Task #014B one-shard control still routes keys, takes a separate
accounting mutex and checks SET admission twice. Treat historical comparisons
separately from comparisons across shard counts in the same revision.

Compare 1, 4, 16 and 64 shards with one build. Library callers can select
the count through `Store::with_shard_count`. For an end-to-end run,
set `FERRITE_SHARD_COUNT` before launch and verify the effective
`storage_shards` in the accept-loop startup event. The default is 16.
Keep the protocol, executor, hardware, OS, binary, dataset, workload
generator, concurrency and pipeline depth fixed within each comparison.
Repeat trials with fresh stores and
balance run order. A fixed workload seed reproduces logical keys but each
store randomizes routing, so hot keys may share different shards across
trials. Preserve the workloads and report variability across placements.
Keep production hashing randomized.

Hold the ownership policy, admission checks, limits and Tokio runtime
configuration constant. Record worker count, mutex type, key skew, key
and value sizes, insert versus overwrite mix, multi-key frequency and
rejection rate. Routing and map hashing, copying under a shard guard,
map growth, global accounting and retained GET handles can affect contention and
memory use. Record any changes to those factors and the measurement
boundary.

- Direct `Store` calls cover storage operations and synchronization.
- Typed `command::execute` calls also include response construction.
  Record parsing and encoding separately if added to either library workload.
- End-to-end TCP runs include sockets, decoding, parsing, execution,
  encoding and response delivery. Record client behavior and pipeline depth.

The [frozen EXP-002 study](../benches/experiments/exp-002-sharding/README.md)
has an implemented driver, supervisor and evidence pipeline. Its first
genuine 14-run pilot failed qualification: measurement-window stability,
thermal throttling and cooldown recovery remain unresolved. ENG-015
corrected prospective thermal evidence reduction and ENG-016 introduced
bounded post-preparation and launch readiness. Subsequent host readiness
rehearsals did not establish admission or sustained workload feasibility.
No primary campaign has run. Primary execution and public primary
reporting remain disabled.

Selector, correctness and readiness verification establish no shard-count
performance ranking. Preserve the frozen M2 baseline and historical FAIL
evidence; do not replace these with measurements from later production
revisions. See the [research obligation and return gates](ROADMAP.md#exp-002-research-obligation)
and [methodology](../benches/experiments/exp-002-sharding/METHODOLOGY.md).
[ENG-001](PERSISTENCE.md#open-question-for-adr-006) is closed within the M4
contract, as recorded in [M4 acceptance](milestones/M4-ACCEPTANCE.md).

## Planned workloads

- GET-heavy.
- SET-heavy.
- Mixed reads and writes.
- Single-client.
- Concurrent clients.
- Pipelined workloads.
- TTL workloads.
- Persistence disabled or configured durability modes.

## Measurements

Record:

- Throughput.
- Latency.
- Workload configuration.
- Client count.
- Pipeline depth.
- Dataset characteristics.
- Duration.
- CPU and memory observations where available.

## Environment

Every benchmark report must include:

- CPU and hardware.
- Operating system.
- Software versions.
- Git commit.
- Build mode.
- Server configuration.
- Dataset.
- Client configuration.
- Workload.
- Measurement duration.

## Integrity

No benchmark results may be fabricated or presented without
reproducible evidence.

Performance optimization must be guided by measurements.


## Final-server descriptive characterization

See the [consolidated performance report](FINAL-PERFORMANCE.md)
for the 108 completed descriptive EXP-003 trials and the
[persistence characterization](PERSISTENCE-BENCHMARKS.md)
for detailed persistence results.

These studies do not supersede historical experiment decisions
or establish formal qualification.
