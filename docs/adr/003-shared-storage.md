# ADR-003 — Shared storage and fixed sharding

**Implemented through Task #012.** TCP shares the single-map Tokio mutex
store. Fixed sharding remains a future target.

## Decision

Startup constructs one bounded store per server instance. The generic
listener's closure retains the `Arc<Store>` and passes a clone to each
connection. The handler borrows it during execution. This preserves data
across reconnects without sharing state between independent servers.

## Future sharding

Configure a fixed shard count at startup, including one shard. Validate
the count before allocation and route equal keys consistently for the
store lifetime. The provisional default is 16 shards with an allowed
range of 1 to 64. These engineering choices have not been benchmarked.

## Rationale and checks

Use Tokio mutexes provisionally so contended waits can suspend tasks.
Blocking mutexes are simpler for short uncontended sections but can block
runtime workers. Sharding allows disjoint access at the cost of routing
and [multi-lock coordination](004-command-atomicity.md).

Run the same semantics and capacity tests against the baseline and the
sharded store. Verify that connections share data within one server and
that separate servers remain isolated.

## Planned EXP-002

Compare one shard with multiple shards in the same implementation under
equivalent limits, datasets and client workloads. Vary concurrency and
key skew. Measure throughput, tail latency and lock wait time. The
hypothesis is that independent keys benefit from sharding while hot keys
and multi-key operations may reduce that benefit. No results exist yet.
Follow the [benchmark guide](../BENCHMARKS.md).
