# FerriteKV Security

## Security Objectives

FerriteKV prioritizes bounded resource consumption, safe protocol
handling, credential protection, persistence integrity and
predictable failure behavior.

## Network

- The default bind address is `127.0.0.1:6379`. The optional
  `FERRITE_BIND_ADDR` override accepts IPv4 and IPv6 loopback socket
  addresses, including port zero. Invalid and non-loopback values fail
  startup with a nonzero exit status.
- Until authentication is implemented, the server validates both the
  configured address and the actual bound socket against the loopback
  policy. Local processes can connect without credentials and
  can read, overwrite or delete any key in the shared database.
- TLS is outside v1 scope.

## Authentication

Authentication is planned. The design calls for one configured password
with no default, connection-specific authentication and comparisons
that minimize timing leakage. Logs must omit credentials and raw
request payloads.

## Resource Limits

The server must enforce limits for incoming frames, bulk strings,
array elements, connections, buffers and relevant queues.

Timeouts and backpressure must be implemented where appropriate.

The RESP2 connection handler reads at most 8 KiB at a time, further capped
by the remaining space within the decoder's 2 MiB frame limit. The decoder
retains incomplete frame bytes and consumes complete frames individually.
The input backing allocation is capped at the frame limit, with temporary
overlap during growth. The decoder copies argument payloads within the
frame limit. Response encoding uses the encoder's 2 MiB wire limit and
bounded temporary storage. The handler keeps one response buffer and lets
the operating system apply socket backpressure.

The idle, frame assembly and response write timeouts default to 300, 15
and 15 seconds, respectively. Timeouts close the connection. Terminal
framing errors may receive a bounded static error before closure. The
handler closes the socket when shutdown is signalled or the watch channel
closes, including during a partially completed response write.

SIGINT and SIGTERM on Unix, or Ctrl+C on Windows, notify the listener
and handlers through shared shutdown state. The server closes its
listening socket before draining active connection handlers. After the
configured grace period, it requests cancellation of remaining handlers
and waits for their tasks to exit. Cancellation depends on cooperative
asynchronous handlers yielding to Tokio. A blocking handler can delay
shutdown indefinitely.

### Library commands and storage

Each store independently caps live entries (default 100,000) and the sum
of key and value lengths (default 64 MiB). An empty pair consumes an entry.
SET copies visible bytes into store-owned buffers so even tiny slices of
large caller allocations cannot pin those allocations in the map.
Replacements reuse the stored key. Capacity errors contain no input bytes.

These caps exclude map buckets retained after deletion, allocator overhead,
temporary overlap during copies and outstanding GET snapshots. Callers can
keep old values alive after overwrite or deletion. The caps provide no RSS
guarantee. Fallible reservations cover map growth and payload buffers.
Other allocations can still terminate the process on exhaustion.

`command::execute` validates command semantics independently of TCP. Direct
library callers must bound argument counts, key and value sizes, per-command
work, concurrent waits and retained replies. A `PING` or `ECHO` reply retains
the caller's original message backing allocation. Hashing, copying and
processing multi-key lists run synchronously under the mutex, so large
inputs can delay other operations. TCP bounds each request and admits
at most one operation per connection at a time (256 connections by
default). Shutdown cancels queued waiters. The storage lock is released
before encoding and writing. The server validates both positive storage
limits before bind. Embedders supplying a store to the handler must
construct it with the intended limits, since admission uses the store's
own limits. See [response sizing](PROTOCOL.md#tcp-response-limits-eng-010).

## Persistence

Persistence is planned. Persistence files must receive appropriate
permissions.
Recovery must reject unsafe or malformed complete records.
Incomplete trailing records may be handled only according to
the documented recovery policy.

## Memory Safety

FerriteKV is intended to use safe Rust.

Unsafe code is not planned unless a compelling, documented and
reviewed requirement arises.

## Limitations

FerriteKV v1 does not provide TLS, multi-user ACLs, distributed
security or guaranteed prevention of all operating-system
resource exhaustion.

Rust alone does not establish that a server is secure.
