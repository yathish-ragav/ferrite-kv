# ADR-004 — Linearizable commands and lock ordering

**Implemented for one lock.** All clients use the same mutex per server.
The handler polls shutdown before resuming a waiting command. Dropping
a waiter cancels it. After acquisition the operation runs to completion
without suspension. Shutdown can still interrupt delivery of its reply.

## Decision

Each command must appear to take effect at one instant between invocation
and completion, even across shards. Multi-command transactions are excluded.
DBSIZE must return an exact count from one consistent state.

## Future fixed sharding

1. Determine the distinct required shard indexes. Acquire each lock once
   in ascending order before evaluating the operation or mutating data.
2. Preserve the original arguments. EXISTS counts every occurrence of
   a present key. DEL counts each successful removal once.
3. Finish admission checks before mutation. Once mutation begins, complete
   it and its accounting without suspension. Release guards before response
   encoding or network I/O.

## Rationale and checks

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
