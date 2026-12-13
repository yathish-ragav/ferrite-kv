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

### RESP2 connections

The TCP connection handler owns the stream, decoder, encoder and buffers.
It exposes an async entry point for the listener's handler closure. The
binary's startup path will wire these together in the runtime integration
increment. The networking layer currently handles temporary PING and ECHO
commands with binary-safe bulk arguments.

The handler decodes and writes one response at a time, preserving order and
applying TCP backpressure while a client is slow to read. It checks shutdown
between requests and yields to Tokio after every 32 completed responses.

An idle deadline applies when the input buffer is empty and the handler
is ready to receive a request. A partial frame gets an absolute assembly
deadline based on when its first byte was read. Buffered partial pipeline
bytes keep that deadline even while an earlier response is being written.
Complete buffered frames can still be handled in order. Each complete
response write has its own deadline, including any waits for socket capacity.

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
