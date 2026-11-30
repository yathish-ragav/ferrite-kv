# FerriteKV Persistence

## Persistence Model

FerriteKV v1 uses an append-only file (AOF) for mutation persistence.

AOF records use RESP-encoded mutation commands.

## Mutation Ordering

The intended mutation sequence is:

1. Validate the command.
2. Serialize the canonical mutation.
3. Append through the persistence subsystem.
4. Apply the in-memory mutation.
5. Return the response.

The durability policy determines the synchronization guarantees.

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
