# ADR-005 — Bounded storage admission

**Implemented for M2 and extended in Task #014B.**
`ServerConfig::storage_limits` and both store constructors share validation.
The executable uses the provisional defaults. Embedders can set limits
programmatically. All clients share both ceilings.

## Original single-lock decision

`Store::new` requires positive `usize` limits. Zero is invalid for either
bound to avoid ambiguity between disabled storage and unlimited capacity.
All positive values are inclusive ceilings. The map grows on demand, so
construction neither allocates the maximum nor promises it will fit.
Provisional defaults are 100,000 entries and 64 MiB (67,108,864 bytes).

The entry count is the map length. Logical payload is the sum of
`key.len() + value.len()` over live entries. Under the same lock as mutation,
check the entry ceiling before adding a key and charge both lengths.
For replacement subtract the old value length before adding the new one.
Checked addition overflow exceeds any representable limit. Checked
subtraction uses lengths from charged entries only. DEL releases each
removed pair exactly once.

SET checks capacity before copying. It uses `HashMap::try_reserve(1)`
for new entries and fallible buffer reservations for retained payloads.
All fallible steps precede logical mutation. A failure can leave spare map
capacity but preserves entries and accounting. There is no eviction.
Sharding must maintain both limits across all writers and shards.

## Task #014B decision

A single Tokio mutex protects the authoritative committed entry and
logical payload totals across all shards. The entry count equals the sum
of map lengths. There are no per-shard quotas or secondary payload counters.
DEL subtracts actual stored charges on each successful removal and publishes
one pair of totals for the entire batch.

SET inspects the key under its shard and keeps that guard through commitment.
Check admission under accounting, checking entries before bytes on insertion.
On success release accounting while reserving map space and copying a new
pair or just the replacement value. Other shards may commit in this interval.
Reacquire accounting and recompute the full decision with fresh totals,
including after a reportable preparation failure. A deterministic rejection
takes precedence. If admission still succeeds, return any reservation error
or apply the prepared change and publish both counters without suspension.

Neither check reserves future capacity. Cancellation or rejection can leave
spare buckets. Concurrent preparation can temporarily exceed the committed
payload limit in physical memory. See [resource limits](../SECURITY.md#library-commands-and-storage).
The first check cannot authorize a future durable append. At Task #014B,
ENG-001 remained open. It was subsequently closed within the accepted
[M4 persistence contract](../PERSISTENCE.md#open-question-for-adr-006); see
[M4 acceptance](../milestones/M4-ACCEPTANCE.md).

## Rationale and checks

Frame limits cannot bound a sequence of valid writes. A byte limit alone
underestimates the cost of many tiny entries. Logical accounting excludes
map capacity, allocator overhead, connection buffers and in-flight values,
so it cannot guarantee a resident memory ceiling.

Test both boundaries, growing and shrinking overwrites, duplicate deletes
and concurrent writers competing for the last available capacity. A
rejected overwrite must leave the previous value readable. Reconcile
counters with actual contents after each workload.
