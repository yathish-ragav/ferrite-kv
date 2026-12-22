# FerriteKV Protocol

## Protocol Version

The executable implements a bounded subset of RESP2.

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
untrusted byte stream. Competing malformed-header violations can yield
different terminal `DecodeError` variants depending on the bytes supplied in
each call (for example, `InvalidTerminator` versus `HeaderTooLong`). Both
classifications terminate the session and preserve the accepted network error
and closure contract. The `competing-header-errors` synthetic corpus seed
retains this independently reviewed distinction.

Unsupported commands are command-level errors and are handled above the
protocol decoder.

## Supported commands

TCP and library execution use the same parser and executor for decoded
requests. Only command names ignore ASCII case. Keys use byte equality.
Arguments and bulk replies are binary-safe.

| Command | Arguments | Reply |
| --- | --- | --- |
| `PING` | Zero | Simple string `PONG` |
| `PING` | One bulk argument | The argument as a bulk string |
| `ECHO` | Exactly one bulk argument | The argument as a bulk string |
| `SET` | One key and one value | Simple string `OK` after successful application, or a static error on rejection |
| `GET` | One key | Bulk string for a live value, including an empty value, or null bulk string for a missing or expired key |
| `DEL` | One or more keys | Integer count of live removals. Missing, expired and repeated keys add no removals |
| `EXISTS` | One or more keys | Integer count of live arguments, including each occurrence of a duplicate |
| `DBSIZE` | Zero | Integer count of all live entries in one storage snapshot |
| `EXPIRE` | One key and signed seconds | Integer 1 for a live key (deadline assignment or immediate removal), or 0 for a missing or expired key. Out-of-range deadlines and unavailable clocks produce static errors |
| `TTL` | One key | Integer −2 for a missing or expired key, −1 for a live permanent key, or remaining seconds for a live volatile key |

Unsupported commands return `-ERR unsupported command\r\n`. Empty requests,
wrong argument counts and trailing `SET` options also return static errors.
These and storage rejections allow later requests in the same pipeline.
Each connection executes one command and writes its reply before starting
the next. Other clients can interleave operations between commands.

The executor also rejects directly constructed `DEL` and `EXISTS` commands
with empty key lists before accessing storage. Their error bodies are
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

### Expiration

`EXPIRE` accepts only canonical signed ASCII seconds, `0` or `-?[1-9][0-9]*`,
within the inclusive `i64` range. It checks arity before parsing the entire
integer payload. Positive seconds assign or renew a live key's deadline.
Nonpositive seconds remove a live key immediately. A valid `EXPIRE` on an
expired resident reclaims it and returns 0. `TTL` rounds remaining milliseconds
to the nearest second with ties up. Stored deadlines remain live at equality,
so a TTL of zero can describe a live key. A successful plain `SET` clears the
deadline, while rejection preserves it. Conditional `EXPIRE`, `PEXPIRE`,
`PTTL`, `PERSIST` and `SET` options are excluded.

| Failure | Static RESP2 error body |
| --- | --- |
| Wrong EXPIRE arity, including trailing options | `ERR wrong number of arguments for EXPIRE` |
| Wrong TTL arity | `ERR wrong number of arguments for TTL` |
| Invalid integer or unrepresentable positive deadline | `ERR value is not an integer or out of range` |
| Clock unavailable for positive assignment | `ERR expiration clock unavailable` |

See the [expiration contract](EXPIRATION.md) for time observations, arithmetic,
admission and cancellation semantics.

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
| `MemoryLimitExceeded` | `ERR storage memory limit exceeded` |
| `EvictionRecordLimitExceeded` | `ERR storage eviction record limit exceeded` |
| `ReservationFailed` | `ERR storage reservation failed` |

Error bodies are fixed FerriteKV messages and contain no request bytes.
Direct library callers supply their own argument size and work limits.
The decoder and encoder apply their respective framing and response limits
when used. See the [library resource limits](SECURITY.md#library-commands-and-storage).

### M6 storage errors

The [M6 memory contract](MEMORY.md#admission-and-bounded-sampling) defines
`ERR storage memory limit exceeded` and
`ERR storage eviction record limit exceeded` as additional static SET
rejections. Both fit the existing 46-byte line reply budget, permit pipeline
continuation and leave the prepared mutation unapplied. M6D maps both
errors through the shared and persistent storage rejection paths. The
executable retains its legacy default policy and supports explicit opt-in
through M6E startup settings. The internal AOF
EVICTSET effect adds no client command or wire syntax.

## Connection commands

M5B implements password-only AUTH and zero-argument QUIT. M5C adds
authorized INFO (bare, server or persistence), CONFIG GET (save or
appendonly), and bare COMMAND with 14 descriptors. The nine-variant
library command parser remains unchanged. See the
[security contract](SECURITY.md#authorization-and-reply-precedence) for
exact replies, state transitions and smaller pre-authentication limits,
and the [metadata contract](SECURITY.md#operational-metadata) for exact
arrays, sections, selectors and static errors. Metadata is connection-local.
M7F additionally implements explicit `INFO reliability`
on the policy-bound runtime path, with the fixed schema in
[RELIABILITY.md](RELIABILITY.md#metric-schema-and-event-semantics). Legacy
sections and descriptors retain their original bytes.

Eviction remains planned.

## Encoder Response Types

The encoder supports the following RESP2 types. The supported commands use all six types. Metadata uses arrays for CONFIG GET and COMMAND.

- Simple strings.
- Errors.
- Integers.
- Bulk strings.
- Null bulk strings.
- Arrays.

## TCP response limits (ENG-010)

The TCP handler fixes the encoder and the authorized/disabled decoder at
their defaults for every valid `ServerConfig`. Pending sockets use the
smaller fixed M5B decoder limits. Storage limits can restrict admission further. They cannot
increase the maximum network bulk payload. The 2 MiB request frame can hold a
1,048,576-byte `PING` or `ECHO` message, or a short key and a `SET` value
of that size. The largest bulk reply, including a later `GET`, adds 12 bytes
(`$`, seven digits and two CRLF pairs). Its 1,048,588 bytes fit within
the 2,097,152-byte encoder limit. Integer replies take at most 23 bytes
even for signed `i64`. Null and `+OK` take five bytes each, `+PONG` seven,
and every current static error fits within 46 bytes including framing.
The longest is `-ERR value is not an integer or out of range\r\n`.
EXPIRE and TTL arity errors and the clock error also fit that budget.
The maximum encoded legacy INFO reply is 73 bytes, CONFIG GET 30 bytes and
COMMAND 638 bytes (three array levels and at most 14 elements per array).
The explicit M7F reliability bulk has a hard 8192-byte response limit.
All metadata errors fit the existing 46-byte static error budget.
All mutation replies therefore fit independently of the stored data.
Configuration validation has no codec override to reconcile with these
fixed defaults. The encoder's independent custom limits remain available
to library callers.

Library callers can configure codecs independently. Validating each codec
alone does not guarantee that replies fit. Callers choosing custom limits
must budget for the encoded replies, including framing, before executing
mutations. The public handler also accepts an externally populated store
whose values can exceed the network bulk limit. A `GET` still returns the
whole value if encodable. On any encoding failure the handler closes without
writing that reply or executing later frames. No value is truncated to fit.
Network failure or shutdown during delivery can lose part or all of a
reply without undoing an applied mutation.

## Exclusions

Inline protocol and RESP3 are outside v1 scope.
Full Redis command compatibility is not a goal.

## Redis differential verification

[Task #016](../tests/differential/README.md) exercised the seven M2 commands
over RESP2 against Redis 6.0.16. Each of three isolated runs recorded 3,164
exact typed matches, 10 command-specific wrong-arity matches, and two
intentional differences. Redis accepts trailing `SET NX` and implements
`TYPE`, which are outside FerriteKV's M2 command contract. The results
cover the tested command cases and generated workloads within the limits
above.

The M3 expiration campaign extends correctness coverage separately with
Redis 6.0.16. Positive TTL replies are checked against per-server monotonic
observation brackets. See the [differential guide](../tests/differential/README.md#m3-expiration-correctness)
and [M3 acceptance record](milestones/M3-ACCEPTANCE.md) for the cases,
intentional compatibility differences and results.

## Deterministic robustness verification

The [M7C review record](milestones/M7C-REVIEW.md) documents independent request
and response oracles, generated and golden boundaries, resource assertions,
synthetic corpus replay and terminal pipeline isolation. The existing wire
contract and limit values remain authoritative. Coverage-guided verification
requires the separately reviewed tooling gate.
