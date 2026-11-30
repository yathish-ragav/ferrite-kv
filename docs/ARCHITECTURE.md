# FerriteKV Architecture

## Overview

FerriteKV is a single-node, concurrent, Redis-compatible in-memory
key-value server written in Rust.

The architecture prioritizes correctness, predictable concurrency,
data integrity, recoverability, security and measurable performance.

## Architectural Boundaries

- Protocol: RESP2 framing and parsing.
- Server: TCP connections, networking and connection lifecycle.
- Command: Command validation, semantics and dispatch.
- Storage: Key-value state, TTL and eviction.
- Persistence: Append-only file operations and recovery.
- Configuration: Runtime configuration and validation.
- Error: Application and subsystem error handling.

## Runtime

FerriteKV will use the Tokio multi-thread runtime.

Network operations must not unnecessarily block runtime workers.
Storage synchronization must use narrow critical sections.
No synchronous storage lock may be held across an await point.

## Storage

Storage will use sharded HashMaps.

Sharding is configured at startup and is not dynamically rebalanced.
Cross-shard operations are not transactional in v1.

Expiration uses lazy expiration and periodic sampled cleanup.
Eviction uses approximate memory accounting and sampled LRU.

## Persistence

Mutations will be persisted through an append-only persistence
subsystem. Persistence ordering, durability policies and recovery
behavior are documented in PERSISTENCE.md.

## Scope

FerriteKV v1 is single-node.

Replication, clustering, distributed consensus, transactions,
Lua scripting, Redis Streams, AOF compaction and full Redis
compatibility are outside v1 scope.
