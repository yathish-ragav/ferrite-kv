# FerriteKV Protocol

## Protocol Version

The M1 executable implements a bounded subset of RESP2.

## Accepted Request Format

Commands are transmitted as RESP arrays containing bulk strings:

```text
*<argument-count>\r\n
$<byte-length>\r\n
<payload>\r\n
...
```

The decoder accepts empty arrays structurally, empty bulk strings, and
arbitrary binary payloads. Payloads are not required to be UTF-8.

The decoder rejects null bulk strings, nested arrays, inline protocol,
RESP3 types, invalid numeric syntax, and malformed CRLF framing.

## Frozen Decoder Limits

- Maximum arguments: 64.
- Maximum individual bulk payload: 1 MiB.
- Maximum encoded frame: 2 MiB.
- Maximum header length: 32 bytes, including prefix and CRLF.

Frame accounting includes the array header, all bulk headers, payload bytes,
and each payload terminator. Limits are checked before waiting for declared
oversized payloads. Numeric and size arithmetic is checked for overflow.

The input buffer is caller-owned. Decoding consumes exactly one complete
frame and leaves subsequent pipelined bytes untouched. Incomplete input is
not an error and is retained for a later decode attempt.

## Malformed Requests

Malformed framing returns a controlled protocol error. The connection layer
must close the connection rather than attempt to resynchronize within an
untrusted byte stream.

Unsupported commands are command-level errors and are handled above the
protocol decoder.

## M1 TCP Commands

Command names are case-insensitive. Arguments and bulk replies are
binary-safe.

| Command | Arguments | Reply |
| --- | --- | --- |
| `PING` | Zero | Simple string `PONG` |
| `PING` | One bulk argument | The argument as a bulk string |
| `ECHO` | Exactly one bulk argument | The argument as a bulk string |

Unsupported commands return `-ERR unsupported command\r\n`. Wrong
argument counts return a command error. Command errors allow subsequent
well-formed requests on the same connection.

## M2 Library Commands

The library parses and executes all seven M2 commands. Task #012 will
connect this executor to the TCP server. `PING` and `ECHO` produce the same
replies as the M1 dispatcher. Storage keys use case-sensitive byte equality.

| Command | Arguments | Reply |
| --- | --- | --- |
| `SET` | One key and one value | Simple string `OK` after successful application, or a static error on rejection |
| `GET` | One key | Bulk string for a present value, including an empty value, or null bulk string for a missing key |
| `DEL` | One or more keys | Integer count of actual removals. Missing and repeated keys add no removals |
| `EXISTS` | One or more keys | Integer count of present arguments, including each occurrence of a duplicate |
| `DBSIZE` | Zero | Integer count of all live entries in one storage snapshot |

The parser rejects trailing `SET` options. The executor also rejects
directly constructed `DEL` and `EXISTS` commands with empty key lists
before accessing storage. Their error bodies are
`ERR wrong number of arguments for DEL` and
`ERR wrong number of arguments for EXISTS`. The other variants encode their
arity in their shape. Empty keys, values and messages are valid payloads.

The executor checks conversions from storage's `usize` counts to RESP2's
`i64`. Before `DEL` runs, it checks that the argument count fits, because
that count bounds any successful removal total. `EXISTS` counts at most
its given arguments and `DBSIZE` counts actual live entries. Both are
read-only and check their results after reading. Every `usize` fits in
`i64` on 32-bit targets. On 64-bit targets, a numeric value above `i64::MAX`
returns `ERR count exceeds RESP2 integer range`.

### Storage errors

`SET` failures produce these static error bodies. The encoder adds the
`-` prefix and CRLF. A successfully constructed store has already passed
limit validation. The mapping includes that construction error for
completeness.

| Storage error | RESP2 error body |
| --- | --- |
| `InvalidLimits` | `ERR invalid storage limits` |
| `EntryLimitExceeded` | `ERR storage entry limit exceeded` |
| `PayloadLimitExceeded` | `ERR storage payload limit exceeded` |
| `ReservationFailed` | `ERR storage reservation failed` |

Error bodies are fixed FerriteKV messages and contain no request bytes.
Direct library callers supply their own argument size and work limits.
The decoder and encoder apply their respective framing and response limits
when used. See the [library resource limits](SECURITY.md#library-commands-and-storage).

## Planned v1 Functionality

The roadmap includes TCP exposure of the M2 library commands, TTL
commands (`EXPIRE` and `TTL`), authentication (`AUTH`), and limited
support for `INFO`, `QUIT`, `COMMAND`, and `CONFIG GET`. Sharded storage,
TTL expiration, eviction, and append-only persistence are also planned.

## Encoder Response Types

The encoder supports the following RESP2 types. The M1 dispatcher emits
simple strings, bulk strings, and errors. The M2 library executor also
returns integers and null bulk strings.

- Simple strings.
- Errors.
- Integers.
- Bulk strings.
- Null bulk strings.
- Arrays.

## Exclusions

Inline protocol and RESP3 are outside v1 scope.
Full Redis command compatibility is not a goal.
