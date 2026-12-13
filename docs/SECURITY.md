# FerriteKV Security

## Security Objectives

FerriteKV prioritizes bounded resource consumption, safe protocol
handling, credential protection, persistence integrity and
predictable failure behavior.

## Network

- Default bind address: 127.0.0.1.
- Until authentication is implemented, startup rejects non-loopback
  addresses in both the configuration and the bound listening socket.
- External exposure without TLS must generate a clear warning.
- TLS is outside v1 scope.

## Authentication

- A single configured password is supported.
- No default password is provided.
- Credentials must never be logged.
- Authentication is connection-specific.
- Authentication comparison should minimize timing leakage.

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

On shutdown, the server closes its listening socket before draining
active connection handlers. After the configured grace period, it
requests cancellation of remaining handlers and waits for their tasks
to exit. Cancellation depends on cooperative asynchronous handlers
yielding to Tokio. A blocking handler can delay shutdown indefinitely.

## Persistence

Persistence files must receive appropriate permissions.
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
