# ADR-004 — Linearizable commands and lock ordering

**Implemented for fixed shards in Task #014B.** The original single-lock
implementation used one mutex per server. In that implementation, the
handler polled shutdown before resuming a waiting command. Dropping a
waiter cancelled it. After acquiring the single mutex, the operation
ran to completion without suspension. Shutdown could still interrupt
delivery of its reply.

## Decision

Each command must appear to take effect at one instant between invocation
and completion, even across shards. Multi-command transactions are excluded.
DBSIZE must return an exact count from one consistent state.

## Original fixed-sharding requirements

1. Determine the distinct required shard indexes. Acquire each lock once
   in ascending order before evaluating the operation or mutating data.
2. Preserve the original arguments. EXISTS counts every occurrence of
   a present key. DEL counts each successful removal once.
3. Finish admission checks before mutation. Once mutation begins, complete
   it and its accounting without suspension. Release guards before response
   encoding or network I/O.

## Task #014B decision

Rank shard mutexes by index with accounting last. A 64-bit mask identifies
the distinct required shards. Acquire the lowest remaining index first and
keep its guard in the corresponding slot of a fixed array. Waits for other
locks always increase in rank. Accounting never waits for another lock.
Under this discipline the current storage paths cannot form a circular lock
dependency. A large batch can still delay other requests on earlier shards.

GET observes one locked shard. EXISTS observes all its shards simultaneously.
SET retains its shard across both admission checks, releasing accounting
during preparation. DEL takes accounting after locking all its shards.
SET and DEL publish both committed totals after applying the complete map
change while retaining all affected guards. This gives one linearization
point per mutation. Conflicting map readers cannot observe earlier physical
changes, and accounting readers cannot observe a partial transition.
DBSIZE reads the committed entry count under accounting alone. A failed
admission check linearizes at that protected decision.

Dropping an acquisition future releases its earlier guards and any prepared
data. No logical reservation needs rollback. The handler still polls shutdown
first, including when a lock becomes ready. After the final acquisition the
mutation runs synchronously and survives loss of the reply. The lock order
and cancellation argument cover in-memory commands only. ENG-001 remains
open for [ADR-006](../PERSISTENCE.md#open-question-for-adr-006).

## Original rationale and checks

Request-order locking can deadlock on reversed key lists. Independent
shard reads can combine states that never coexisted. One implementation
option for DBSIZE is to hold all shard locks in order while summing
lengths. This can delay unrelated requests. Using an admission counter
instead would require proving that it always reflects committed changes.

Test reversed requests and duplicate keys with bounded waits. A concurrent
EXISTS or DBSIZE must never observe half of a multi-key DEL. Cancel a
waiting operation both before its first lock and while it holds a subset.
Verify all acquired guards are released, data and counters are unchanged,
and another operation can proceed. A lost reply after application does
not undo a mutation.
