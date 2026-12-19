# ADR-006 — Persistence ordering and admission

**Accepted for M4A at `7295d7ca253d19cf8d71193af7cabdbb22eee612`
following independent architectural review and green CI.** This satisfies
the ENG-001 architecture gate. M4B through M4E passed implementation
review and CI. [Integrated verification](../milestones/M4-ACCEPTANCE.md)
and final ENG-001 closure await independent M4F review and green CI.
The [persistence contract](../PERSISTENCE.md) specifies the decision. The accepted [M2](../milestones/M2-ACCEPTANCE.md) and
[M3](../milestones/M3-ACCEPTANCE.md) implementations remain in memory only.

## Decision

When persistence is enabled, give one supervised thread exclusive access to
one private store and its append-only file (AOF). Serialize **all** store
operations, including reads and physical reclamation, through this owner.
Use a bounded FIFO for client work. Keep parsing, socket I/O and response
encoding on the existing concurrent connection paths. Leave disabled mode
and the public in-memory API alone.

The owner prepares one complete transition, appends its canonical effect,
applies the prepared transition synchronously and releases the result only
after the selected durability requirement is met. No storage guard spans
file I/O. Exclusive ownership keeps the preparation valid even while the
guards are released. The owner must finish an accepted transition or stop
service and require recovery.

## Where the current guarantees end

This is the code at the M4 entry revision `8aeb676`. The boundaries below
explain why adding an append to the executor alone would be insufficient.

| Path | Current decision and ownership |
| --- | --- |
| [Config](../../src/config.rs), [main](../../src/main.rs), [listener](../../src/server/listener.rs) | Validate loopback, limits, shard count and timeouts. Construct one shared store, register signals, bind and start maintenance. Acquire a connection permit before accept. The listener drains handlers and can abort them after grace. The supervisor can drop maintenance directly. There is no durable owner to drain. |
| [Connection](../../src/server/connection.rs), [parser](../../src/command/mod.rs), [executor](../../src/command/executor.rs) | Decode and parse one bounded request. Validate arity, signed seconds, direct empty lists and DEL count representability before mutation. Only storage calls suspend execution. The biased shutdown select can drop the whole operation. Response construction, encoding, socket write and client receipt are separate. |
| [Store](../../src/storage/mod.rs) | Randomized routing to 1–64 Tokio mutexes. Acquire distinct shards in increasing order, accounting last. No accounting holder waits for a shard. GET clones a live immutable value. EXISTS counts duplicate arguments in one snapshot. DBSIZE reads accounting alone with zero volatile residents, otherwise drops it, locks all shards and samples once. |
| `Store::set`, `admit_set` | Hold the key shard through both checks. Charge physical residents, even expired ones. Check insertion entry count before key and value bytes. Replacement retains the slot and key, subtracts actual old value length and charges the new value. Neither check reserves capacity after unlocking. |
| `ShardState::prepare_set`, `copy_payload`, `commit_set` | Release accounting during `try_reserve(1)` for a new bucket and `try_reserve_exact` for independent visible bytes. Copy only the new value for replacement. Recheck fresh totals even after preparation failure. A limit error wins. Only success installs the permanent value, unlinks any deadline and publishes totals under both guards without suspension. |
| `Store::del`, [expiration](../../src/storage/expiration.rs) | DEL holds the whole batch and accounting. One lazy time sample covers volatile targets. `remove_charged` removes each resident once, repairs links and releases charges, counting only live removals. EXPIRE checks positive multiplication before locking, then samples under shard and accounting and checks addition before lookup. Renew a live deadline, delete immediately for nonpositive seconds or reclaim an expired target for zero. |
| [Clock](../../src/storage/clock.rs), [maintenance](../../src/storage/maintenance.rs) | Live through deadline equality. A process-local maximum prevents reversal. Failed samples use the floor for existing deadlines, reject positive assignments and skip cleanup. After a 10 ms delay the rotating driver tries up to eight shards with accounting last and up to four candidates per visited shard. Each successful volatile visit uses one sample. Reads never reclaim. |

On the shared path, cancellation during acquisition drops partially acquired
guards and prepared bytes. Spare buckets may survive. Once synchronous application
begins, cancellation cannot split map, expiration links and accounting.
A lost reply cannot roll it back. See [ADR-001](001-command-boundaries.md),
[ADR-002](002-binary-ownership.md), [ADR-003](003-shared-storage.md),
[ADR-004](004-command-atomicity.md) and [ADR-005](005-storage-admission.md).

## Counterexamples

- **Append then call SET.** With one slot free, A passes its first check.
  B on another shard takes the slot during A's copy. A must now reject.
  Even without B, map or payload reservation can fail. Logging A first
  would replay a rejected write. Releasing the shard also allows a prepared
  overwrite to become an insertion. An executor-side precheck fixes neither.
- **Apply then append.** A becomes visible to GET, B overwrites A and
  appends first, then A appends. Replay leaves A where memory held B.
  A crash, cancellation or disk error in the gap can instead lose A
  entirely. Restoring old bytes cannot retract an observation or safely
  undo later accounting, deadline changes and reuse of capacity.
- **Serialize only writers.** EXPIRE renews at the old deadline. While
  append waits, an uncoordinated GET observes the old deadline passed.
  Publishing the renewal now makes a missing key reappear. A maintenance
  visit could even remove the prepared target. Protecting just the target
  also misses exact DBSIZE, multi-key reads and global capacity.

## Alternatives considered

| Design | What makes it coherent | Cost and decision |
| --- | --- | --- |
| Bounded single owner, one transition in flight | All observations and changes have one order. The owner has exclusive use of the prepared buckets, bytes and accounting. Blocking file operations run on that same dedicated thread. | Accepted v1 design. No reservation ledger, second writer queue or cross-task commit protocol. A slow write, synchronization, large read or cleanup delays later work, including disjoint reads. |
| Concurrent preparation with reservations and a sequenced writer | Reserve entry and byte growth globally, pin affected versions and insertion capacity, fence conflicting readers, cleanup and exact size observations, then finalize in log order. Do not spend pending frees. Release tickets on pre-append failure and transfer irrevocable work to a supervisor. | Could overlap disjoint work. Requires ordered acquisition across batches, timed decisions behind fences, cancellation-safe queues, version and bucket stability, invalidation and failure propagation. Reservations alone protect neither liveness nor publication order. Defer. |
| Single writer plus a shared read barrier | Acquire exclusive access before the protected decision through application. Every reader and maintenance operation must participate. Release individual storage guards for I/O. | Allows simultaneous reads between writes. Adds barrier fairness, reader clock publication and cancellation coordination while retaining write stalls. Defer unless measurements warrant it. |

Holding shard and accounting guards over disk waits conflicts with the
[storage contract](../EXPIRATION.md#residency-admission-and-atomicity).
Moving just the append onto a blocking pool leaves cancellation and
completion ownership unresolved. No throughput or latency ranking follows
from these alternatives.

## Consequences and implementation gates

- In AOF mode the coordinator takes over cancellation responsibility at
  enqueue. A disconnected client may still change state. Acceptance occurs
  later, at complete append. The protected time decision fixes the logical
  instant of a successful timed mutation even if disk work crosses a deadline.
- Record the effective time with each mutation. Bound replay using expiry
  proved by **historical** time. A separately synchronized metadata file
  preserves the clock floor across crashes, even after read-only observations.
  This adds potential synchronous I/O to reads and maintenance under every
  policy. Mutation records alone miss those observations.
- The [failure rules](../PERSISTENCE.md#failure-state-matrix) prefer stopping
  over serving an uncertain state. A complete unacknowledged record can
  recover. A lost unsynchronized suffix can include acknowledged deletes.
- Review the [open questions and gates](../PERSISTENCE.md#review-and-implementation-sequence)
  at each implementation increment. M4B covers the format codec and
  structural prefix checks. Semantic replay, the file owner and runtime
  integration have separate acceptance gates.

The [accepted runtime](../PERSISTENCE.md#m4e-runtime-integration) at
`031debfea0b3fa222672174312431d612b7d9d27` implements the decision with
16 total queued and executing turns. Successful insertion transfers
responsibility to the owner. Complete append commits it to applying the
prepared effect or stopping service. The [policy](../PERSISTENCE.md#durability-policies)
determines when the result can leave the owner. A socket error cannot undo
an applied effect. The in-memory path retains its original cancellation rules.
