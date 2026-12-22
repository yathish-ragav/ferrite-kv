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
- Storage: Key-value state, admission and storage-level expiration. Eviction is planned.
- Persistence: Format-1 AOF codec, replay, exclusive file ownership and
  supervised execution on supported GNU/Linux systems.
- Configuration: Runtime configuration and validation.
- Error: Application and subsystem error handling.

## Runtime

The executable starts a Tokio multi-thread runtime, initializes tracing
with `RUST_LOG`, and validates the server configuration. The optional
`FERRITE_BIND_ADDR` accepts a numeric IPv4 or IPv6 socket address and
defaults to `127.0.0.1:6379`. Loopback port zero requests a port from the OS.
External addresses require a fixed port, a validated credential, exactly
`FERRITE_ALLOW_EXTERNAL=1` and an eligible assigned private unicast address
on GNU/Linux. Startup validates the bind override first, then the optional
`FERRITE_SHARD_COUNT`. The shard override accepts ASCII decimal strings
matching `[1-9][0-9]*` with numeric values from 1 through 64, including
non-powers of two. It defaults to 16 when absent. Invalid configuration
exits with status 1 and a static diagnostic on stderr before allocating the
store or binding. Security validation uses a blocking read-only loader
after registering shutdown signals and before constructing a store or owner.
Signal registration and bind failures also report an error on stderr and exit with status 1.
A signal observed during credential preflight prevents service publication.
The executable retains the blocking loader's join until its result is
disposed, within the existing shutdown grace period. Expiry exits with
status 1 before Tokio runtime teardown can wait indefinitely for the loader.
A signal-free startup stall requires an external startup deadline.

With all [AOF overrides](PERSISTENCE.md#m4e-runtime-integration) absent,
the executable constructs one `Arc<Store>` from
`ServerConfig::storage_limits` and `ServerConfig::storage_shards` before
binding. Configuration validation and store construction use the same
positive-limit check. The private representation of `ShardCount` restricts
the programmatic setting to 1 through 64, with a default of 16. The listener's
handler closure owns the shared handle and clones it once per admitted
connection. Each command borrows that store. Closing one connection leaves
the database available to others, including new clients. Independent
servers have separate maps. Dropping the last handle releases the store.

Startup registers SIGINT and SIGTERM handlers on Unix and a Ctrl+C
handler on Windows before binding. The executable binds through the
policy-bound listener, which owns the socket, validated configuration and
immutable security policy. It independently checks interface eligibility and
the actual endpoint immediately after bind and at accept-loop entry, and
logs the actual address only after those checks. The shared loop checks each
accepted stream's local endpoint before dispatch to the fixed RESP2 handler.
The legacy generic listener and public connected-stream handlers remain
loopback-only. The `TCP accept loop started`
event records the address, `max_connections` and the configured
`storage_shards` used to construct the store.

Network operations must not unnecessarily block runtime workers.
Storage synchronization must use narrow critical sections.
No synchronous storage lock may be held across an await point.

### In-memory shutdown

After a successful bind the executable clones the store handle for one
maintenance future. It polls the signal, listener and maintenance in that
priority order. A signal sets a shared watch state observed by the listener,
maintenance and all connection handlers. Tokio retains notifications received
after registration, and the watch state stays set even if the listener has
yet to poll it. The listener stops admitting connections and closes the
listening socket before waiting for active handlers. Shutdown cancels
pending connection I/O, so responses already being written may be truncated.

The handler's biased select polls the watch receiver before the entire
serve loop, including execution. An already true value or channel closure
stops the handler. It also checks between requests and before executing
a parsed command. If shutdown and a queued lock are both ready when polled,
shutdown wins and dropping the waiter leaves storage unchanged. A signal
arriving after the check can race a ready operation. A waiter may already
hold some shards or a prepared SET. Dropping it releases guards and temporary
buffers. No other task continues its work. Once a mutation begins it
completes synchronously, including accounting, before cancellation can take effect.

The listener allows a default 10-second grace period for handlers to
exit, then aborts and joins any remaining tasks. Tokio cancellation
requires handlers to yield. The executable waits for listener cleanup before reporting shutdown completion.
On signal or maintenance termination, it drops maintenance and its store
handle before awaiting the listener. An unexpected maintenance return or
unwind signals stop and returns failure after listener cleanup. Listener
failure signals shared shutdown before joining handlers. Completed handler
joins are polled during capacity acquisition, accept and retry backoff.
Unexpected joins, permanent accept invalidity and exhausted unclassified
accept errors are essential failures. See the [listener policy](RELIABILITY.md#m7e-listener-error-policy).
Cancellation of the parent drops the maintenance future directly. A cycle
already running finishes synchronously before cancellation can take effect.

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
Each complete frame enters the shared [authorization gate](SECURITY.md#authorization-and-reply-precedence).
The gate handles AUTH and QUIT locally. After authorization, INFO, COMMAND
and CONFIG GET are parsed by the connection-local metadata module before
ordinary requests enter the [typed command path](PROTOCOL.md#supported-commands).
Metadata derives only the immutable AOF-enabled bit from the selected backend
and cannot acquire storage locks or FIFO permits.
The listener captures the monotonic accept time before spawning the handler.
Pending sessions use 4096-byte frames, 1024-byte bulks and a 15-second
absolute deadline through the full login reply. At the successful write
boundary, the decoder switches to ordinary limits while preserving the suffix
and its first-byte time. The same shutdown watch covers both paths.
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

`Command::parse` consumes a `Request` and validates the nine supported command
forms. `command::execute` consumes the typed command, borrows a `&Store`,
and returns a typed RESP2 `Response`. The caller handles encoding and I/O.
The handler turns parser errors into static error responses. The executor
maps storage failures. Both allow the next request on the same connection.

`PING` with a message and `ECHO` move the argument handle into the reply.
`GET` moves the immutable snapshot returned by storage. `SET` borrows the
key and value bytes and leaves normalization to storage. `EXPIRE` and `TTL`
borrow the key bytes. The parser validates canonical signed seconds for
`EXPIRE`, storage decides time and liveness, and the executor converts TTL
milliseconds into a rounded RESP2 integer. See
[ADR-001](adr/001-command-boundaries.md) and [ADR-002](adr/002-binary-ownership.md).

Storage calls are the executor's only suspension points. Storage releases
its guards before the executor constructs the response. Dropping a command
future while it waits for storage leaves the data and accounting intact.
Once a mutation is applied, it remains applied even if the response is
discarded. Response construction, encoding and a complete socket write are
separate steps. Even a successful write cannot confirm the client read
the reply. See [response limits](PROTOCOL.md#tcp-response-limits-eng-010).

## Storage

Each `storage::Store` owns a fixed vector of shards. A shard contains one
Tokio mutex protecting a private, independently randomized
`HashMap<Bytes, Entry>`. Each entry holds an immutable `Bytes` value.
`Store::new(limits)` and `Store::with_shard_count(limits, count)` use the
same implementation, including for one shard. There is no resharding.

One store-owned `RandomState` hashes each binary key as a byte slice.
There is no production hash-seed override. The hash modulo the shard
count selects the same shard throughout the store lifetime. Map lookup
hashes the key independently. Equality is case-sensitive and empty keys
and values are valid.

The lock order is ascending shard index followed by the accounting mutex.
DEL and EXISTS build a `u64` mask of distinct indexes and acquire the
lowest remaining bit first. A fixed array holds guards by shard index.
The operations route the original arguments again while all required
shards are held. No path holding accounting waits for a shard.

| Operation | Protected effect or observation |
| --- | --- |
| GET | Clone the value handle under one shard only if live. |
| SET | Retain one shard through both resident admission checks. Only success clears expiration. |
| DEL | Hold all required shards and accounting. Reclaim all targeted residents and count each live removal once. |
| EXISTS | Count every live argument, including repetitions, in one simultaneous shard snapshot. |
| DBSIZE | Return the resident count under accounting alone when no deadlines exist. Otherwise release accounting, lock all shards in order and subtract expired list members at one time. |
| `Store::expire` | Under one shard and accounting, set or renew a live deadline, delete immediately or reclaim an expired target. |
| `Store::ttl` | Under one shard, distinguish missing, permanent and remaining milliseconds. |

Empty DEL and EXISTS slices return zero at the storage API. The parser and
executor require at least one key. [ADR-005](adr/005-storage-admission.md)
describes construction limits, checked accounting and rejection behavior.

SET checks global admission, releases accounting for fallible reservation
and copying, then recomputes admission from fresh counters. Other shards
can consume or release capacity between checks. Neither the first check
nor preparation reserves logical capacity. A failed check determines the
rejection at that instant. A reservation failure is returned only if the
final check still permits the write.

Mutations publish map changes, expiration links and resident entry, payload
and volatile counts (per shard and globally) synchronously under all affected shards and accounting.
Time-dependent decisions use one protected observation after lock acquisition.
A reader of an affected key cannot enter until the shard is released.
DBSIZE and other admission checks cannot observe intermediate counters.
GET and EXISTS need no accounting because their queried entries are stable
while the required shards are held. Separate commands can interleave.

Lock acquisition is the only suspension point. Cancellation while waiting
can leave spare map capacity but preserves logical contents and accounting.
The API exposes no guards or shard identities.
See [ADR-003](adr/003-shared-storage.md) and
[ADR-004](adr/004-command-atomicity.md) for routing and lock ordering.
Multi-command transactions remain outside v1 scope.

M3B implements the storage portion of the [expiration contract](EXPIRATION.md).
Deadlines are absolute Unix milliseconds. Equality is live. Reads leave
expired residents charged until removal or replacement. With deadlines,
DBSIZE traverses all volatile entries and may delay unrelated requests.
M3C exposes `EXPIRE` and `TTL` through the command and TCP paths.
The [accepted M6 memory contract](MEMORY.md) and [ADR-008](adr/008-memory-accounting-and-eviction.md)
define nominal resident accounting, elastic shard budgets and bounded local
sampled LRU through separately authorized implementation gates. M6B
adds local R/P/V accounting and an optional noeviction ceiling based on
A = P + 256R to the shared and private storage paths. Recency and dense
resident index primitives use the existing shard protection and common
removal path. Sampling metadata is disabled by default in the executable.
M6C adds structural
encoding and validation of the durable composite effect. M6D enables
optional sampled LRU through validated library constructors. Both SET
checks use a provisional destination-shard-only plan with at most five
candidates per round and sixteen removal rounds. Global accounting is
released during target preparation and reacquired for the complete final
check. Victims, target, deadlines, dense slots, recency, nonce and counters
publish together while the shard and accounting protections are held.

### Bounded expiration maintenance

The in-memory [executable path](../src/main.rs) sleeps for 10 ms of Tokio monotonic time
before the first cycle and after each completed cycle. A true shutdown
value or closed watch channel takes priority over a ready delay. The driver
checks again before work. There is no catch-up or detached task.

Library callers can retain one driver from `Store::expiration_maintenance()`
and call its synchronous [cycle](../src/storage/maintenance.rs) themselves.
It attempts up to eight distinct consecutive shards, rotating past empty
and busy shards. Each attempt uses nonblocking acquisition of one shard,
then accounting only for a nonempty volatile list. With both held, one
valid storage clock sample governs up to four successive candidates,
limited by the initial list length. A failed sample skips that shard.
Live candidates advance the list cursor. Expired candidates use the same
charged removal as DEL, repairing links and advancing or clearing the cursor.
The driver publishes resident, payload and volatile totals and releases both
guards before attempting another shard. See the
[work bounds](SECURITY.md#library-commands-and-storage).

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

### Task #014B sharding verification

The same six history scenarios now run on 1, 16 and 64 shards with the
Task #013 checker unchanged. After clients finish, `check_usage` checks
public size, locks all shards in order and takes accounting last. It checks
each key's placement and independently reconstructs both committed totals.
The [sharding tests](../src/storage/tests/sharding.rs) discover equal-length
keys for selected indexes using the actual store. They hold a shard while
observing unrelated progress, check duplicate acquisition, and exercise
cross-shard admission and batch visibility. Timeouts bound waits.
This checkpoint left partial acquisition and contention between SET
checks for Task #015.

### Task #015 adversarial verification

The [private tests](../src/storage/tests/adversarial.rs) control the real
futures without hooks in storage. They disable cooperative budget yields
for individual manual polls. No other task polls the operation. A held
guard, shard inspection and Tokio's FIFO mutex handoffs distinguish a
lock wait from an unrelated pending poll. Each cancellation runs both
with the blocker held and with the permit granted before the next poll.
In the latter case an immediate failed `try_lock` after release checks
that a waiter really queued. Test drivers never await a shard while
holding accounting.

- Reversed, repeated arguments drive DEL and EXISTS through shard 0 to
  a blocked shard 63. After cancellation GET can read shard 0 even while
  shard 63 remains blocked. Another DEL holds all three target shards
  before waiting for accounting. Retrying removes each key once.
- For SET, a probe queues behind the first accounting request. It stays
  blocked after the initial guard drops, then acquires accounting when
  the writer runs again. The writer retains its shard and queues behind
  the probe. This second request follows successful initial admission
  and the synchronous call to `prepare_set`. Only the final wait leaves
  spare buckets on an initially empty shard in these tests. The overwrite
  buffer itself is private to the future. The tests observe the handoffs
  and logical state, without inspecting temporary bytes or forcing a
  reservation failure.
- With two writers the initial queue is B, A, probe. Both writers requeue
  behind the probe, which still sees the original totals. B then commits
  before A resumes. A must reject a lost entry or byte budget, prefer the
  entry error when both limits fail and preserve a rejected overwrite.
  A shrinking B or a duplicate DEL between checks instead releases space.
  The tests spend the released capacity after checking A's actual charge.
- A controlled queue on shards 0, 1 and 63 orders overlapping deletions,
  duplicate EXISTS snapshots and reinsertion. A separate two-worker
  [history](../src/storage/tests/concurrency.rs) races four clients on
  3, 16 and 64 shards. Four keys occupy three shards. EXISTS weights of
  1, 2, 4 and 8 identify each visible subset. The unchanged checker must
  find one legal order for all seven replies and the final state. The
  starting barrier guarantees neither overlap nor any particular order.

The [loopback cases](../src/storage/tests/adversarial/tcp.rs) run the
listener and manually poll its real connection handler. A pipeline first
commits SET, then blocks on a partial DEL, DEL accounting or either SET
accounting request. Shutdown must finish the handler, leave exactly the
first reply followed by EOF and skip the trailing SET on a separate shard.
The listener must drain, and the shared store must remain usable. These
cases control the watch signal at poll boundaries. A signal arriving
inside synchronous application can still race completion.

See the [verification record](BENCHMARKS.md#task-015-adversarial-checks)
for the accounting workload, repetitions and limitations.

## Persistence

M4A accepted the persistence ordering architecture. M4B provides a
bounded record codec and read-only structural prefix validator. M4C adds
[private storage transitions and semantic replay](PERSISTENCE.md#m4c-storage-and-replay-boundary).
The [M4D file owner](PERSISTENCE.md#m4d-file-owner) combines these paths
in a blocking library API. A single mutable owner holds the directory,
lock and append descriptor alongside the private store. Each turn checks
due barriers, persists any required clock advance and completes before the
next turn. A prepared mutation spans file I/O without holding a guard.
Any uncertain outcome closes access to the store. Recovery constructs
a new owner only after validating the full stream and publishing the
recovery barrier. Offline repair is a separate, explicit operation.

[M6C](PERSISTENCE.md#m6-format-extension) adds a versioned structural
codec, including format-2 framing, EVICTSET grammar and partial-tail
validation. Format identity is explicit throughout the structural scan,
and record buffers remain bounded by the M4 maximum. M6D adds
version-aware semantic replay through a read-only library entry point.
The private prepared composite owns its victim handles and target resources
and freezes the decision time. Semantic recovery verifies explicit victims
at historical time across current shard routing, applies their releases and
SET together, and rebuilds indexes after clean EOF. M6E integrates explicit format selection with the existing file owner and
offline repair. It retains format 1 as the default and requires format 2
for persistent sampled LRU.

With [persistence enabled](PERSISTENCE.md#m4e-runtime-integration), the
executable registers signals before starting recovery. It binds only after
the owner reports readiness. Handlers use the same decoder, parser and
encoder. All seven store commands transfer to the owner through one FIFO
with 16 total queued and executing turns. The owner schedules expiration
and synchronization between turns. PING, ECHO and parsing remain local as before. AUTH, QUIT, authorized metadata and pending
denials are handled before either executor or FIFO admission. The private
credential policy stays with serving tasks, outside owner configuration. A dropped handler can cancel admission until insertion. The owner
then retains responsibility through completion or service failure.

A signal or listener exit cuts off admission, wakes waiters and starts
drain. The blocking supervisor monitors progress, enforces the separate
total drain deadline and joins the owner. Fatal owner failure closes the
listener and connections, abandons queued work and exits unsuccessfully.

## Scope

FerriteKV v1 is single-node.

The current executable serves nine ordinary commands and five connection
commands AUTH, QUIT, INFO, COMMAND and CONFIG over TCP, with periodic
bounded expiration cleanup. M5B authentication and M5C metadata are accepted.
M5D implements restricted external exposure pending review. Interface
snapshots do not attest to trusted routing or firewall isolation. TCP is
plaintext and external deployment remains unqualified. Eviction is planned.

Replication, clustering, distributed consensus, transactions,
Lua scripting, Redis Streams, AOF compaction and full Redis
compatibility are outside v1 scope.
