# FerriteKV Architecture

## Overview

FerriteKV is a single-node, concurrent in-memory key-value server written
in Rust. It supports a subset of Redis commands.

The architecture prioritizes correctness, predictable concurrency,
data integrity, recoverability, security and measurable performance.

## Architectural Boundaries

- Protocol: RESP2 framing and parsing.
- Server: TCP connections, networking and connection lifecycle.
- Command: Command validation, semantics and dispatch.
- Storage: Key-value state and admission. TTL and eviction are planned.
- Persistence: Planned append-only file operations and recovery.
- Configuration: Runtime configuration and validation.
- Error: Application and subsystem error handling.

## Runtime

The executable starts a Tokio multi-thread runtime, initializes tracing
with `RUST_LOG`, and validates the server configuration. The optional
`FERRITE_BIND_ADDR` environment variable accepts an IPv4 or IPv6 loopback
socket address and defaults to `127.0.0.1:6379`. Port zero requests a port
from the OS. Invalid configuration, signal registration failures, and
bind failures produce an error on stderr and a nonzero exit status.

After validation the executable constructs one `Arc<Store>` from
`ServerConfig::storage_limits` before binding. Configuration validation
and store construction use the same positive-limit check. The listener's
handler closure owns the shared handle and clones it once per admitted
connection. Each command borrows that store. Closing one connection leaves
the database available to others, including new clients. Independent
servers have separate maps. Dropping the last handle releases the store.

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

The handler's biased select polls the watch receiver before the entire
serve loop, including execution. An already true value or channel closure
stops the handler. It also checks between requests and before executing
a parsed command. If shutdown and a queued lock are both ready when polled,
shutdown wins and dropping the waiter leaves storage unchanged. A signal
arriving after the check can race a ready operation. Once the operation holds
the lock, it completes synchronously, including accounting, before
cancellation can take effect. No execution task or separate execution deadline is needed.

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
Each complete frame passes through the [seven-command path](PROTOCOL.md#m2-commands).
Bulk arguments and replies are binary-safe. The handler drains complete
buffered requests before reading again. EOF discards an incomplete tail.

The handler decodes and writes one response at a time, preserving order and
applying TCP backpressure while a client is slow to read. It checks shutdown
between requests and yields to Tokio after every 32 completed responses.

An idle deadline applies when the input buffer is empty and the handler
is ready to receive a request. A partial frame gets an absolute assembly
deadline based on when its first byte was read. Buffered partial pipeline
bytes keep that deadline during earlier command execution and writes.
Complete buffered frames can still be handled in order. Each complete
response write has its own deadline, including any waits for socket capacity.

## Command parsing and execution

`Command::parse` consumes a `Request` and validates the seven M2 command
forms. `command::execute` consumes the typed command, borrows a `&Store`,
and returns a typed RESP2 `Response`. The caller handles encoding and I/O.
The handler turns parser errors into static error responses. The executor
maps storage failures. Both allow the next request on the same connection.

`PING` with a message and `ECHO` move the argument handle into the reply.
`GET` moves the immutable snapshot returned by storage. `SET` borrows the
key and value bytes and leaves normalization to storage. See
[ADR-001](adr/001-command-boundaries.md) and [ADR-002](adr/002-binary-ownership.md).

Storage calls are the executor's only suspension points. Storage releases
its guard before the executor constructs the response. Dropping a command
future while it waits for storage leaves the data and accounting intact.
Once a mutation is applied, it remains applied even if the response is
discarded. Response construction, encoding and a complete socket write are
separate steps. Even a successful write cannot confirm the client read
the reply. See [response limits](PROTOCOL.md#tcp-response-limits-eng-010).

## Storage

The library provides a bounded single-lock `storage::Store`. Each instance
owns a private `HashMap<Bytes, Entry>` with standard randomized hashing.
Each entry holds an immutable `Bytes` value. One Tokio mutex protects the
map and its logical payload counter.

Keys use case-sensitive byte equality. Empty keys and values are valid.

| Operation | Behavior under the lock |
| --- | --- |
| GET | Clone the value handle, returning `None` only for a missing key. |
| SET | Admit and copy a new pair or replace only the value of an existing key. |
| DEL | Remove present keys and count actual removals. Repeated or missing keys add nothing. |
| EXISTS | Count every present argument, including repetitions. |
| DBSIZE | Read the exact map length. |

Empty DEL and EXISTS slices return zero at the storage API. The parser and
executor require at least one key. [ADR-005](adr/005-storage-admission.md)
describes construction limits, checked accounting and rejection behavior.

Lock acquisition is the only suspension point. Each operation observes or
commits one consistent state before unlocking, including the entire key
list for DEL or EXISTS. Cancellation while queued has no effect. Once
acquired, the guard stays local through the synchronous operation and drops
before the caller can encode a reply or perform I/O.

The API exposes no guards or shard identities. Future sharding will fix
the shard count at startup without dynamic rebalancing. It must preserve
global admission, exact size and atomic multi-key operations.
See [ADR-003](adr/003-shared-storage.md) and
[ADR-004](adr/004-command-atomicity.md) for routing and lock ordering.
Multi-command transactions remain outside v1 scope.

The planned expiration design uses lazy expiration and periodic sampled
cleanup. The planned eviction design uses approximate memory accounting
and sampled LRU.

### Task #013 concurrency verification

The accepted single-lock TCP server at `98bead6` is the reference checkpoint.
Each completed command must have one effect or observation between its
invocation and return. Separate commands, including adjacent requests in
a pipeline, can observe different states. A client can rely on its own
pipeline order. Socket write completion establishes no order across clients.

The [storage histories](../src/storage/tests/concurrency.rs) exercise the
public API with two to four Tokio clients. A barrier coordinates their
start without guaranteeing overlap or a particular lock order. Each client
awaits its previous call before invoking the next. The tests retain actual
`GET` handles through subsequent mutations. They check binary equality,
empty and missing values, conflicting writes, duplicate arguments, exact
size and admission against [one sequential history](BENCHMARKS.md#concurrent-correctness-baseline).
After all clients finish, public reads cover every possible live key.
The existing `check_usage` helper checks exact size and independently sums
live key and value lengths against the charged counter and both ceilings.
This measures logical payload only.

The [TCP integration tests](../tests/tcp_connection.rs) use three clients
on one ephemeral loopback listener. They compare complete RESP2 replies
for competing pipelines, atomic batch removal and visibility, and races
for the last entry or payload capacity. They check the shared state after
receiving replies and retry on the rejected connection after freeing space.
Pipelined commands have no individually inferred history intervals.

Cancellation stays separate from completed histories. Existing tests in
[`src/storage/tests.rs`](../src/storage/tests.rs) drop queued mutations,
check accounting and subsequent progress, and poll an actual TCP handler
with shutdown pending while locked, at release, and after application.
After sharding, rerun the workloads, model, command tests and TCP cases
unchanged. Adapt private accounting, ownership inspection and deterministic
lock control to the new representation, including cancellation during
partial lock acquisition as described in [ADR-004](adr/004-command-atomicity.md).

## Persistence

Mutations will be persisted through an append-only persistence
subsystem. Persistence ordering, durability policies and recovery
behavior are documented in PERSISTENCE.md.

## Scope

FerriteKV v1 is single-node.

The current executable serves M2 commands over loopback TCP.
Authentication, persistence, expiration and eviction are planned.

Replication, clustering, distributed consensus, transactions,
Lua scripting, Redis Streams, AOF compaction and full Redis
compatibility are outside v1 scope.
