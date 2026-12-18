# FerriteKV

FerriteKV is a Rust project building a single-node, concurrent in-memory
key-value server. It serves nine commands over a bounded RESP2 subset.
Each server starts with an empty database shared by all its clients.
Stopping the server loses all data.

## Run FerriteKV

Build and run from the repository root with stable Rust and Cargo.

```sh
cargo build --locked --release
./target/release/ferrite-kv
```

The default address is `127.0.0.1:6379`. Set `FERRITE_BIND_ADDR` to use a
different IPv4 or IPv6 loopback socket address. Port zero requests an
available port from the OS. The startup log reports the bound address,
and `RUST_LOG` controls logging. Local clients can connect without
credentials. See the [security policy](docs/SECURITY.md).

Set `FERRITE_SHARD_COUNT` at startup to select 1 through 64 storage shards.
The default is 16. Use ASCII decimal digits with a nonzero first digit
(`[1-9][0-9]*`), including non-power-of-two counts such as `3`. An invalid
value produces a configuration error on stderr and exits with status 1
before the server binds. The `TCP accept loop started` event reports the
effective count as `storage_shards`.

After confirming the startup log shows FerriteKV on port 6379, try these
commands in another terminal with `redis-cli`. Substitute the logged port
if you selected a different one. Each invocation opens a new connection.

```sh
redis-cli -p 6379 PING                       # PONG
redis-cli -p 6379 SET ferrite smoke          # OK
redis-cli -p 6379 GET ferrite                # "smoke"
redis-cli -p 6379 EXISTS ferrite ferrite     # 2
redis-cli -p 6379 DBSIZE                     # 1 on a fresh server
redis-cli -p 6379 TTL ferrite                # -1
redis-cli -p 6379 EXPIRE ferrite 60          # 1
redis-cli -p 6379 DEL ferrite ferrite        # 1
redis-cli -p 6379 GET ferrite                # (nil)
```

## Implemented

- Bounded RESP2 request decoding and response encoding with binary-safe
  bulk arguments and replies.
- Asynchronous TCP on Tokio with bounded concurrent connection admission,
  bounded buffers, and separate idle, frame assembly, and response write
  timeouts.
- Ordered pipelining with backpressure and `TCP_NODELAY` on accepted sockets.
- `PING`, `ECHO`, `SET`, `GET`, `DEL`, `EXISTS`, `DBSIZE`, `EXPIRE` and `TTL`. Command names
  ignore ASCII case. Keys are case-sensitive. Unsupported commands and
  `SET` and `EXPIRE` options return recoverable errors. See the [protocol guide](docs/PROTOCOL.md).
- Per-key expiration with signed seconds, immediate deletion for nonpositive
  `EXPIRE` durations, and nearest-second TTL reporting. Expired keys become
  logically absent when their deadline is passed.
- Graceful shutdown on SIGINT or SIGTERM on Unix and Ctrl+C on Windows.
  The listener stops admitting clients and waits for handlers to exit.
  Cancellation is cooperative, and a reply in progress may be truncated.
  See the [runtime and shutdown design](docs/ARCHITECTURE.md).

## Storage and compatibility

Each shard has a Tokio mutex. Multi-key commands lock all required shards
in ascending order. A separate mutex protects exact global resident accounting.
`DBSIZE` counts live entries, using an all-shard snapshot when deadlines exist.
The shared defaults are 100,000 resident entries and 64 MiB of resident key
and value bytes, including expired entries awaiting reclamation.
Concurrent SET preparation, retained snapshots, buffers, map capacity and
allocator overhead can raise RSS above this logical payload limit.
A successful `SET` clears an existing deadline. A rejected overwrite leaves
the old value and deadline intact. Admission can reject writes to unrelated
keys until expired resident charges are released. The executable periodically
reclaims expired residents in bounded cycles, sleeping 10 ms after each
completed cycle and attempting at most eight shards and 32 candidates per
cycle. Contention, scheduling delays or clock failure can defer cleanup
indefinitely. Library users can drive cycles with
`Store::expiration_maintenance()`.
The per-store effective clock is nondecreasing. A backward wall-clock step
can prolong a lifetime, and a failed sample rejects new positive assignments
while existing deadlines use the last effective time.
See the [expiration contract](docs/EXPIRATION.md). A lost reply can leave
a completed mutation in place.

Library users can pass `ServerConfig::storage_limits` and
`ServerConfig::storage_shards` to `Store::with_shard_count`. Construct a
`ShardCount` with `ShardCount::new(n)` for any integer from 1 through 64.
`Store::new(limits)` uses 16. The shard count is fixed for the store lifetime.
FerriteKV has no runtime resharding or production hash-seed override.

This is a limited Redis-compatible command subset. Clients that require
other commands such as `COMMAND` or `CONFIG` may fail.

## Planned for v1

The roadmap includes authentication, approximate memory
accounting and sampled LRU eviction, and append-only persistence with
configurable durability and crash recovery. See the
[persistence design](docs/PERSISTENCE.md).

## Benchmarks

The [benchmark guide](docs/BENCHMARKS.md) links to EXP-001, a loopback
`PING` experiment comparing throughput with and without server-side
`TCP_NODELAY`. The artifact records the revisions, workload, raw
measurements, reproduction steps, and limitations.
M3 expiration correctness checks use deterministic clocks, loopback
integration and Redis 6.0.16 comparisons. Expiration performance, reclamation
latency and the cost of exact live DBSIZE remain unmeasured. See the
[M3 acceptance record](docs/milestones/M3-ACCEPTANCE.md). EXP-002 remains
an outstanding research obligation.
