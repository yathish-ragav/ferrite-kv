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

## Persistence files

The [M4D file owner](PERSISTENCE.md#m4d-file-owner) requires a private
directory and exclusive operational control. Use a dedicated service
account. Anyone with access to its files can read plaintext values.
Protect the offline preservation directory as carefully as the database.
Advisory locking coordinates cooperating owners. It cannot prevent an
external process with sufficient privileges from modifying files or
replacing directories. CRCs detect many accidental errors and provide
no authentication. Enabling the AOF makes unauthenticated local client
writes persist across restarts. Protect access to the host accordingly.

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

Each store independently caps resident entries (default 100,000) and the sum
of key and value lengths (default 64 MiB). An empty pair consumes an entry.
SET copies visible bytes into store-owned buffers so even tiny slices of
large caller allocations cannot pin those allocations in the map.
Replacements reuse the stored key. Capacity errors contain no input bytes.

Both ceilings include expired entries until removal or replacement.
The volatile count tracks residents with deadlines. Expiration links share
stored key backing and add metadata outside the logical payload charge.
Without a maintenance driver, expired residents remain charged until
foreground removal or replacement. With volatile entries, DBSIZE can
lock all shards and traverse all volatile residents, delaying other commands.
EXPIRE validates full signed integer syntax before storage, which checks
positive deadline arithmetic before mutation. Integer and clock errors are
static. A failed clock reading can prolong visibility at the last effective
time and rejects new positive expiration assignments.

Executable maintenance attempts at most eight shards, eight accounting
locks and eight clock samples per cycle. It inspects at most four candidates
per shard, 32 total, and removes at most 32 residents. It follows volatile
links without scanning spare map capacity. These bounds limit structural
work. Hashing, collisions, deallocation and scheduling can still delay
other commands and shutdown. Persistent contention or clock failure can
leave capacity occupied indefinitely. The executable coalesces clock
failures from commands and maintenance into one flag. After releasing all
guards it reports a static warning at most once per minute, retaining the
flag between eligible checks.

SET retains one shard through preparation and the final admission check.
Different shards can prepare copies concurrently, including writes that
ultimately lose a race for capacity. The following bounds describe visible
bytes in those copies.

- For a store with S shards and payload limit P, at most S SETs can hold
  their respective shards in preparation or waiting to commit. Each passed
  initial admission, so each can prepare at most P visible bytes. S times P
  is a conservative allowance for these copies in addition to committed
  data. At the defaults this allowance alone is 1 GiB for library calls.
- With only TCP writers and C admitted connections, at most min(S, C)
  such copies coexist. Each new pair fits within a 2 MiB request frame
  and a replacement copies at most one 1 MiB bulk value. At the defaults,
  16 times 2 MiB gives a conservative 32 MiB allowance for TCP preparation.

Neither estimate bounds RSS. Callers can retain immutable GET snapshots
after overwrite or deletion. Each shard can retain its own high-water
map capacity, even after deletion or a failed SET. Bucket growth,
allocator overhead, decoded inputs, TCP buffers, connection tasks and
runtime allocations are separate. DEL and EXISTS futures carry space for
64 optional guards regardless of the argument count. These slots also
contribute to the size of enclosing command and connection futures.

Fallible reservations cover the shard vector, map growth and payload
buffers. A reported reservation failure leaves logical state intact.
The tests do not inject allocator failures. Other allocations can still
terminate the process on exhaustion.

`command::execute` validates command semantics independently of TCP. Direct
library callers must bound argument counts, key and value sizes, per-command
work, concurrent waits and retained replies. A `PING` or `ECHO` reply retains
the caller's original message backing allocation. Routing, hashing, copying
and processing multi-key lists run synchronously. Large inputs can delay
other operations and cooperative shutdown. TCP bounds each request and admits
at most one operation per connection at a time (256 connections by
default). Shutdown cancels queued waiters. Storage releases all guards
before encoding and writing. The server validates both positive storage
limits before bind. The validated shard count is fixed at construction
and ranges from 1 through 64. On executable startup, an invalid
`FERRITE_SHARD_COUNT`, including a non-Unicode value, produces a static
configuration error without echoing the value and exits with status 1
before store allocation or network binding. Embedders supplying a store
to the handler must construct it with the intended topology and limits. See
[response sizing](PROTOCOL.md#tcp-response-limits-eng-010).

## Persistence

[Opt-in persistence](PERSISTENCE.md#m4e-runtime-integration) requires
explicit startup mode, directory and durability policy. Failed recovery
prevents bind. Incomplete tails require separate offline review. The
single owner holds at most 16 queued or executing requests (32 MiB of
visible request bytes) and prepares one mutation at a time. Budget for
one decoded request per waiting connection, replies, retained snapshots,
record scratch and map capacity separately. File growth is unbounded.
Disk exhaustion can stop reads as well as writes because even a read
may require a durable clock-floor update. A watchdog shutdown is a crash
with unknown outcome.

## Memory Safety

FerriteKV is intended to use safe Rust.

Unsafe code is not planned unless a compelling, documented and
reviewed requirement arises.

## Limitations

FerriteKV v1 does not provide TLS, multi-user ACLs, distributed
security or guaranteed prevention of all operating-system
resource exhaustion.

Rust alone does not establish that a server is secure.
