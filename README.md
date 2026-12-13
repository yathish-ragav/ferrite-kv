# FerriteKV

FerriteKV is a Rust project building a single-node, concurrent in-memory
key-value server. M1 provides its RESP2 and TCP foundation.

## Run M1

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

## Implemented in M1

- Bounded RESP2 request decoding and response encoding with binary-safe
  bulk arguments and replies.
- Asynchronous TCP on Tokio with bounded concurrent connection admission,
  bounded buffers, and separate idle, frame assembly, and response write
  timeouts.
- Ordered pipelining with backpressure and `TCP_NODELAY` on accepted sockets.
- `PING` with zero or one argument and `ECHO` with exactly one argument.
  Unsupported commands return an error. See the [protocol guide](docs/PROTOCOL.md).
- Graceful shutdown on SIGINT or SIGTERM on Unix and Ctrl+C on Windows.
  The listener stops admitting clients and waits for handlers to exit.
  Cancellation is cooperative, and a reply in progress may be truncated.
  See the [runtime and shutdown design](docs/ARCHITECTURE.md).

## Implemented in the M2 library

`ferrite_kv::command::execute` runs `PING`, `ECHO`, `SET`, `GET`, `DEL`,
`EXISTS` and `DBSIZE` against a bounded in-memory store. Task #012 will
connect it to TCP. See the [library command contract](docs/PROTOCOL.md#m2-library-commands).

## Planned for v1

The roadmap includes sharded in-memory storage, storage commands over TCP,
authentication, TTL expiration, approximate memory accounting and sampled
LRU eviction, and append-only persistence with configurable durability
and crash recovery. See the [persistence design](docs/PERSISTENCE.md).

## Benchmarks

The [benchmark guide](docs/BENCHMARKS.md) links to EXP-001, a loopback
`PING` experiment comparing throughput with and without server-side
`TCP_NODELAY`. The artifact records the revisions, workload, raw
measurements, reproduction steps, and limitations.
