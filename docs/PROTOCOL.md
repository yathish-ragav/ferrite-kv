# FerriteKV Protocol

## Protocol Version

FerriteKV v1 implements a bounded subset of RESP2.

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

## Supported Commands

- PING
- ECHO
- SET
- GET
- DEL
- EXISTS
- EXPIRE
- TTL
- DBSIZE
- INFO
- QUIT
- AUTH
- COMMAND
- CONFIG GET

Compatibility commands will have deliberately limited semantics.

## Responses

Responses use RESP2 types:

- Simple strings.
- Errors.
- Integers.
- Bulk strings.
- Null bulk strings.
- Arrays.

## Exclusions

Inline protocol and RESP3 are outside v1 scope.
Full Redis command compatibility is not a goal.
