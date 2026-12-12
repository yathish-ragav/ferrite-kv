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
