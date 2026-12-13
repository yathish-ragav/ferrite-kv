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

## Implemented Commands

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

## Planned v1 Functionality

The roadmap includes `SET`, `GET`, `DEL`, `EXISTS`, `DBSIZE`, TTL
commands (`EXPIRE` and `TTL`), authentication (`AUTH`), and limited
support for `INFO`, `QUIT`, `COMMAND`, and `CONFIG GET`. Sharded
storage, TTL expiration, eviction, and append-only persistence are
also planned.

## Encoder Response Types

The encoder supports the following RESP2 types. The temporary M1
commands emit simple strings, bulk strings, and errors.

- Simple strings.
- Errors.
- Integers.
- Bulk strings.
- Null bulk strings.
- Arrays.

## Exclusions

Inline protocol and RESP3 are outside v1 scope.
Full Redis command compatibility is not a goal.
