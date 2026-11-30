# FerriteKV Protocol

## Protocol Version

FerriteKV v1 implements a bounded subset of RESP2.

## Request Format

Commands are transmitted as RESP arrays containing bulk strings.

Requests must be binary-safe and support:

- Fragmented frames.
- Multiple frames in one read.
- Pipelined commands.
- Empty bulk strings.
- Binary payloads.

## Bounds

Protocol parsing must enforce configurable or explicitly defined limits
for:

- Array elements.
- Bulk-string size.
- Command frame size.
- Input buffering.

Malformed framing must not cause panics or uncontrolled allocations.

## Malformed Requests

Malformed protocol framing results in a protocol error and
connection closure.

Unsupported commands result in a command-level error.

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
