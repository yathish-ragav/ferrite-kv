# ADR-008 — Approximate memory accounting and sampled LRU eviction

**Independently accepted in M6A** at
`94492c768c55cdb8bba4e57ca8b5eac5a818b78c` with GitHub Actions #60. The
[memory contract](../MEMORY.md) specifies the detailed behavior,
format and deterministic acceptance matrix. The accepted M2–M5 architecture
remains in force until separately authorized and verified implementation.

## Context

At the M5 merge (`566525d571be642a6f1e7ca71b86d94208635e7c`), the shared
store limits exact resident count and logical payload globally. Expired
residents stay charged until reclaimed. Key routing is randomized on each
construction and supports every shard count from 1 to 64. Reads that need
one shard acquire only its mutex; mutation accounting serializes briefly
under the existing accounting lock. The map can retain spare buckets and
immutable value snapshots may outlive removal. The
[accepted exclusive owner](006-persistence-ordering.md) prepares an edit
before append and replays canonical effects at historical time. The
[future eviction requirement](../PERSISTENCE.md#future-eviction) specifically
requires atomic recording of victims and dependent writes.

## Accepted decision

- Preserve exact local/global R/P/V and derive a portable approximate
  resident charge A = P + 256R, inclusive of nominal entry, expiration
  and sampling metadata. Apply a separate optional global A ceiling.
  Charge expired residents until physical removal. Use the same weights
  independently of topology, policy and recovery. Real allocator/RSS
  overhead, retained snapshots, spare capacity and temporary work require
  separate accounting and measurement.
- Assign each shard a nominal even share with deterministic integer
  remainder distribution and allow all spare budget to be borrowed.
  Check exact global ceilings at both admission points. Under pressure
  use only the destination shard. Accept conservative rejection when its
  bounded candidate search cannot supply enough capacity. Keep no new
  global lock or admission ledger.
- Maintain per-shard logical recency and a dense vector of normalized
  resident keys, with a reverse slot per entry. Sample five distinct
  candidates per round and stage up to sixteen distinct removals per SET
  check, preferring expired members of the sample, then oldest recency.
  Use two-word stamps with carry and defined saturation and binary tie
  ordering; recency updates stay under existing shard mutexes.
- Reserve and prepare all work before any victim removal. Preserve fresh
  admission after preparation, error precedence and cancellation. Publish
  target, victims, index and accounting atomically. The durable path keeps
  exclusive ownership and appends one version-2 record for the exact live
  victims plus SET, while expired removals retain their monotone time proof.
- Keep format 1 and noeviction as legacy defaults. Require explicit format
  2 selection for persistent sampled LRU, with versioned prologue, record
  and metadata magic and a closed canonical `EVICTSET` effect. Replay
  checks historical victim liveness, applies explicit removals, and never
  samples. Reject incompatible pairs or insufficient recovery ceilings.
  Migration requires separate review. No startup live eviction.

## Alternatives considered

| Budget policy | Advantages | Trade-offs and disposition |
| --- | --- | --- |
| Hard equal split of B per shard | Independent budget checks, predictable nominal local cap | Strands unused capacity, rejects skew and entries larger than one share; budgets smaller than 256 can disable individual shards. With new seeds or counts a previously valid history can fail recovery solely because of placement. Defer. |
| Elastic shared ceiling, local candidates | Uses all unused shares; existing accounting lock enforces global limits; topology-independent replay; one-shard SET | Hot shards can borrow all slack; saturated stores can reject a write to an empty shard. Local samples offer no global LRU guarantee. Recommended for v1. |
| Elastic ceiling, global borrowing and cross-shard victims | Can replace cold entries even when target shard is empty | Requires cross-shard candidate locking, rescans or reservations, canonical acquisition before decision, greater contention and more complicated cancellation. Defer until evidence warrants the complexity. |
| Dynamic hard quotas or persisted topology | May improve selected skew patterns or reproduce placement | Requires transfer synchronization or new persisted routing policy, and introduces configuration/migration/recovery coupling. Defer. |

| Recency and sampling alternative | Disposition |
| --- | --- |
| Global monotonically increasing access counter or exact global LRU list | Adds shared synchronization on GET and invalidates a central M2 concurrency assumption. Defer. |
| Wall-clock recency | Ties, rollback and failed samples complicate recency independent of expiry. Use logical shard-local stamps. |
| Scan first N entries or `HashMap::iter().nth(random)` | HashMap traversal can be proportional to capacity, including empty buckets. A sample-size limit is insufficient. Reject. |
| Reservoir sampling across residents or exact local LRU list | Reservoir requires a scan; a linked LRU list requires pointer/link edits on every touch and implements a different eviction policy. Defer. |
| Dense vector and reverse slots | Bounded direct candidate access, swap-remove on deletion; adds metadata and retained vector capacity. Recommended; account nominal occupied metadata and measure actual storage later. |

| Persistence alternative | Disposition |
| --- | --- |
| Record a standalone DEL followed by SET | A partial append can commit removal alone. Violates atomic acceptance and replay. Reject. |
| Log SET, repeat runtime sampling during replay | Access history, routing, clock and policy are not stable across restart. Can recover a different live database. Reject. |
| Extend format 1 in place | Old readers and tail validators would see an unknown form, and a mixed history would lack explicit format identity. Reject. |
| Explicit version 2 retaining existing record-size bound | New grammar and version-aware prefix/repair checks; large victim lists can exceed the encoded bound and reject an otherwise admissible SET. Recommended over larger scratch and implicit conversion. |

## Consequences and review

The new ceiling is a nominal resident budget. An already-accepted
snapshot, spare allocation capacity or concurrent preparation can make
actual memory usage much higher. Hashing and capacity growth remain
potentially expensive even with bounded candidate work. Elastic budgets
preserve replay under topology changes but permit skew-related starvation.
The original expiration floor, equality, background reclamation, owner
ordering, policy-dependent acknowledgement, authentication and startup
preflight contracts remain applicable. ENG-001 remains closed within M4.
The new format requires its own architectural and implementation review.

The [acceptance matrix](../MEMORY.md#deterministic-acceptance-matrix) and
[implementation gates](../ROADMAP.md#m6-memory-management-gates) require
accounting/index primitives first, versioned codec next, then atomic
storage and semantic replay, file owner/runtime integration and final
verification. M6B passed independent engineering review and GitHub Actions
#61 at `5c884c67159668798ce7785d816d28bc6aa9f617`. M6C passed independent
engineering review and GitHub Actions #62 at
`7495add9e1741dd32e35cdc42909d69732147cab`. M6D implements bounded local
pressure planning, private composite transitions and versioned semantic
replay and passed independent engineering review and
[GitHub Actions #63](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50606009912)
at `29641061e51050d02022a0b3cd324efe4707943a`. M6E implements explicit
versioned file ownership and runtime configuration and passed independent
engineering review and
[GitHub Actions #64](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50622201164)
at `aeb769ec59278b8b4e3106344f68f60e3f29075d`.
The [M6F integrated verification](../milestones/M6-ACCEPTANCE.md) passed
independent review and [CI #65](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50627831826) at
`89883ad1078beccf5d47a49a334bb5b6cb4e186d`. M6 is functionally accepted.
Subsequent implementation gates require
separate authorization.
