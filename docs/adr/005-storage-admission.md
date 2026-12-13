# ADR-005 — Bounded storage admission

**Implemented for M2.** `ServerConfig::storage_limits` and `Store::new`
share validation. The executable uses the provisional defaults. Embedders
can set limits programmatically. All clients share both ceilings.

## Decision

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

## Rationale and checks

Frame limits cannot bound a sequence of valid writes. A byte limit alone
underestimates the cost of many tiny entries. Logical accounting excludes
map capacity, allocator overhead, connection buffers and in-flight values,
so it cannot guarantee a resident memory ceiling.

Test both boundaries, growing and shrinking overwrites, duplicate deletes
and concurrent writers competing for the last available capacity. A
rejected overwrite must leave the previous value readable. Reconcile
counters with actual contents after each workload.
