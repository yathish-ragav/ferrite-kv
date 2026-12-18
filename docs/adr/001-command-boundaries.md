# ADR-001 — Typed commands and subsystem boundaries

**Implemented for M2, extended by M3C.** Task #012 connects TCP to the typed parser,
executor and store. The handler converts parser errors to static responses
and encodes each reply under the [TCP limits](../PROTOCOL.md#tcp-response-limits-eng-010).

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
| EXPIRE | One key and canonical signed seconds |
| TTL | One key |

Only command names use ASCII case-insensitive matching. Reject every
trailing SET or EXPIRE argument, including an empty one. EXPIRE validates
arity before parsing seconds. Invalid syntax produces
static errors before execution. Preserve M1 error text and never reflect
client bytes into error lines.

## Rationale and checks

Validating inside the socket handler would couple semantics to transport.
A closed enum lets an executor match every supported command exhaustively
and makes syntax testable without sockets. Adding a command requires an
explicit parser and executor change.

The executor consumes a `Command`, borrows a `&Store`, and maps its result
to a `Response`. It enforces the minimum key count for directly constructed
`DEL` and `EXISTS` variants. Storage owns deadline arithmetic and liveness,
with TTL rounding in the executor. Storage owns mutation and admission, leaving
future AOF integration to follow the [persistence contract](../PERSISTENCE.md).
Transport retains encoding, ordered execution, backpressure, independent
deadlines and cooperative shutdown. Test that command errors allow later
requests and framing errors terminate the stream.
