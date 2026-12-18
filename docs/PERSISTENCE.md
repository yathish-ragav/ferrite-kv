# FerriteKV Persistence

## Persistence Model

The planned v1 persistence subsystem uses an append-only file (AOF)
for mutation persistence. The current accepted M3 server is in-memory
only; it does not persist or recover mutations.

The existing design targets RESP-encoded mutation records. M4A must
resolve their canonical encoding, replay semantics and corruption-detection
strategy as part of the persistence architecture, before implementation.

## Mutation Ordering

The intended mutation sequence is:

1. Validate the command.
2. Serialize the canonical mutation.
3. Append through the persistence subsystem.
4. Apply the in-memory mutation.
5. Return the response.

The durability policy determines the synchronization guarantees.

### Open question for ADR-006

The current in-memory store admits and applies a mutation in one operation.
It exposes no reservation that survives unlocking. Appending before SET
could record a later rejection. A separate capacity check can race another
writer, and applying first would violate the intended append order.

Before integration, ADR-006 must define how admission stays valid through
append and application, including allocation failure, append failure and
cancellation. Rejected mutations must never enter the AOF. Accepted mutations
must apply in append order so replay observes the same sequence. No AOF
coordination is implemented yet.

## Durability Policies

### always

Request synchronization before acknowledging a successful mutation.

This is the strongest configured policy, subject to operating-system,
filesystem and hardware limitations.

### everysec

Target periodic synchronization approximately every second.

This is not a hard durability guarantee.

### never

Append without actively synchronizing every mutation.

Crash-related data loss is possible.

## Recovery

Recovery occurs before the TCP listener accepts clients.

- Replay valid complete records.
- Discard expired entries during recovery.
- Truncate an incomplete trailing record only at a valid
  incomplete-record boundary.
- Fail recovery on malformed complete records.
- Fail recovery on corruption in the middle of the file.
- Fail recovery on unknown replay commands.

## Scope Limitations

AOF compaction, rotation and advanced recovery tooling
are outside v1 scope.

The AOF may grow indefinitely.
