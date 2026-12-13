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

The executable starts a Tokio multi-thread runtime, initializes tracing
with `RUST_LOG`, and validates the server configuration. The optional
`FERRITE_BIND_ADDR` environment variable accepts an IPv4 or IPv6 loopback
socket address and defaults to `127.0.0.1:6379`. Port zero requests a port
from the OS. Invalid configuration, signal registration failures, and
bind failures produce an error on stderr and a nonzero exit status.

Startup registers SIGINT and SIGTERM handlers on Unix and a Ctrl+C
handler on Windows before binding. The executable binds through the
server listener, which logs the actual address and starts the bounded
accept loop with the RESP2 connection handler.

Network operations must not unnecessarily block runtime workers.
Storage synchronization must use narrow critical sections.
No synchronous storage lock may be held across an await point.

### Shutdown

The executable polls the signal and listener futures together. A signal
sets a shared watch state observed by the listener and all connection
handlers. Tokio retains notifications received after registration, and
the watch state stays set even if the listener has yet to poll it. The
listener stops admitting connections and closes the listening socket
before waiting for active handlers. Shutdown cancels pending connection
I/O, so responses already being written may be truncated.

The listener allows a default 10-second grace period for handlers to
exit, then aborts and joins any remaining tasks. Tokio cancellation
requires handlers to yield. The executable logs shutdown initiation and
completion and waits for listener cleanup before returning. If the
listener returns first, the signal future is dropped with it.

The Unix executable shutdown tests require the `kill` utility on `PATH`
to send signals to the child process.

### RESP2 connections

The listener enables `TCP_NODELAY` on each accepted stream before handing
it to the connection handler. This disables Nagle's algorithm so it
cannot hold a small pipelined reply while earlier data awaits a TCP
acknowledgement. A socket configuration failure closes that connection,
releases its admission permit and logs a warning while the listener
continues accepting connections.

The TCP connection handler owns the stream, decoder, encoder and buffers.
The temporary command set consists of `PING` (optionally with one bulk
argument) and `ECHO` (with one bulk argument). Bulk arguments and replies
are binary-safe.

The handler decodes and writes one response at a time, preserving order and
applying TCP backpressure while a client is slow to read. It checks shutdown
between requests and yields to Tokio after every 32 completed responses.

An idle deadline applies when the input buffer is empty and the handler
is ready to receive a request. A partial frame gets an absolute assembly
deadline based on when its first byte was read. Buffered partial pipeline
bytes keep that deadline even while an earlier response is being written.
Complete buffered frames can still be handled in order. Each complete
response write has its own deadline, including any waits for socket capacity.

## Command parsing

The library parses all seven M2 commands. TCP dispatch still handles only
`PING` and `ECHO`. See [ADR-001](adr/001-command-boundaries.md) for the
execution boundary and [ADR-002](adr/002-binary-ownership.md) for the
ownership contract between the decoder and future storage.

## Storage

M2 will establish a bounded single-lock baseline, then partition the
store into a fixed number of hash maps configured at startup. The server
will not rebalance shards dynamically. See [ADR-003](adr/003-shared-storage.md)
and [ADR-005](adr/005-storage-admission.md) for synchronization and capacity.

Each individual command must be atomic, including commands spanning
multiple shards. Multi-command transactions remain outside v1 scope.
[ADR-004](adr/004-command-atomicity.md) defines lock ordering and cancellation.

The planned expiration design uses lazy expiration and periodic sampled
cleanup. The planned eviction design uses approximate memory accounting
and sampled LRU.

## Persistence

Mutations will be persisted through an append-only persistence
subsystem. Persistence ordering, durability policies and recovery
behavior are documented in PERSISTENCE.md.

## Scope

FerriteKV v1 is single-node.

The current executable serves RESP2 over loopback TCP. Storage commands,
authentication, persistence, expiration and eviction are planned.

Replication, clustering, distributed consensus, transactions,
Lua scripting, Redis Streams, AOF compaction and full Redis
compatibility are outside v1 scope.
