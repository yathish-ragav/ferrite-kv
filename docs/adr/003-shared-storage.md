# ADR-003 — Shared storage and fixed sharding

**Implemented in Task #014B.** Task #012 originally shared a single map
protected by one Tokio mutex. The server still shares one database.

## Decision

Startup constructs one bounded store per server instance. The generic
listener's closure retains the `Arc<Store>` and passes a clone to each
connection. The handler borrows it during execution. This preserves data
across reconnects without sharing state between independent servers.

## Original sharding proposal

Configure a fixed shard count at startup, including one shard. Validate
the count before allocation and route equal keys consistently for the
store lifetime. The provisional default is 16 shards with an allowed
range of 1 to 64. These engineering choices have not been benchmarked.

## Task #014B decision

`Store::new(limits)` selects 16 shards. `Store::with_shard_count` accepts
a validated `ShardCount` from 1 through 64, including non-powers of two.
`ServerConfig::storage_shards` carries that programmatic setting separately
from `storage_limits`. The executable uses the default. Construction reserves
the fixed shard vector fallibly and leaves individual maps empty.

Task #017B1 exposes the existing count through the startup-only
`FERRITE_SHARD_COUNT` setting. The executable defaults to 16 and uses
the validated configuration for both store construction and startup
metadata. See the [runtime configuration contract](../ARCHITECTURE.md#runtime).

Each shard has a Tokio mutex and an independently randomized standard
map. A separate store-owned `RandomState` hashes byte slices. Modulo the
fixed shard count gives a stable placement without requiring powers of
two or a predictable seed. Keys are hashed again for map lookup. No
placement survives as a public or persistent identifier.

One shard uses the same routing and [accounting](005-storage-admission.md)
protocol as multiple shards. Focused tests discover keys for chosen shards
and hold one shard while checking unrelated read and write progress.

## Original rationale and checks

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
