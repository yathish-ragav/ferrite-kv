# ADR-005 — Bounded storage admission

**Accepted M2 target.** Enforce both limits before enabling storage commands
over TCP. No storage settings are active yet.

## Decision

Validate finite positive entry and logical payload limits before allocating
the store. Provisional defaults are 100,000 entries and 64 MiB of key plus
value bytes across the database. These values are subject to review.

Use checked arithmetic and synchronize admission with mutation across all
writers. Charge a new entry for both key and value. On overwrite replace
only the old value charge. Release the entry and its bytes exactly once
on removal. Reject growth beyond either limit without changing existing
data or counters. No eviction is required for this policy.

## Rationale and checks

Frame limits cannot bound a sequence of valid writes. A byte limit alone
underestimates the cost of many tiny entries. Logical accounting excludes
map capacity, allocator overhead, connection buffers and in-flight values,
so it cannot guarantee a resident memory ceiling.

Test both boundaries, growing and shrinking overwrites, duplicate deletes
and concurrent writers competing for the last available capacity. A
rejected overwrite must leave the previous value readable. Reconcile
counters with actual contents after each workload.
