# FerriteKV Security

## Security Objectives

FerriteKV prioritizes bounded resource consumption, safe protocol
handling, credential protection, persistence integrity and
predictable failure behavior.

## Network

- Default bind address: 127.0.0.1.
- Non-loopback binding requires authentication.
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
