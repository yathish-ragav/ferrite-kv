# ADR-001 — Typed commands and subsystem boundaries

**Accepted for M2.** The library parser, executor and store are implemented.
TCP uses the M1 dispatcher. Task #012 covers shared-store TCP integration.

## Decision

The RESP2 decoder validates framing and limits. `Command::parse` consumes
`Request::into_args()` and produces a closed enum for exactly these forms.

| Command | Arguments |
| --- | --- |
| PING | Zero or one message |
| ECHO | One message |
| SET | One key and one value |
| GET | One key |
| DEL, EXISTS | One or more keys |
| DBSIZE | None |

Only command names use ASCII case-insensitive matching. Reject every
trailing SET argument, including an empty one. Invalid syntax produces
static errors before execution. Preserve M1 error text and never reflect
client bytes into error lines.

## Rationale and checks

Validating inside the socket handler would couple semantics to transport.
A closed enum lets an executor match every supported command exhaustively
and makes syntax testable without sockets. Adding a command requires an
explicit parser and executor change.

The executor consumes a `Command`, borrows a `&Store`, and maps its result
to a `Response`. It enforces the minimum key count for directly constructed
`DEL` and `EXISTS` variants. Storage owns mutation and admission, leaving
future AOF integration to follow the [persistence contract](../PERSISTENCE.md).
Transport retains encoding, ordered execution, backpressure, independent
deadlines and cooperative shutdown. Test that command errors allow later
requests and framing errors terminate the stream.
