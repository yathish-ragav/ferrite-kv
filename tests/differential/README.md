# Task #016 Redis differential verification

This campaign compares FerriteKV's M2 commands with Redis 6.0.16 on
loopback TCP. The shared RESP2 subset is `PING [message]`, `ECHO message`,
plain `SET key value`, `GET key`, `DEL key [key ...]`,
`EXISTS key [key ...]`, and `DBSIZE`. Both databases contain string values
only. The standalone runner lives beside the Rust integration tests and
uses Python 3.10 or later with the standard library.

## Reproduce

Run from the repository root on a host with loopback access, a Rust
toolchain, Python, and a trusted Redis server executable. The recorded run
used Redis's Ubuntu split-package symlink. Pass that executable path as
invoked, including the final `redis-server` filename. For an offline build,
use the following commands after the locked Rust dependencies are cached.
`timeout` and `cmp` in this example are from the host's command-line tools.

```sh
set -e
export CARGO_TARGET_DIR=/tmp/ferrite-kv-task016-target
export REDIS_SERVER=/absolute/path/to/redis-server
cargo build --locked --offline --release
python3 -OB -m unittest discover -s tests/differential -v

results_dir=$(mktemp -d /tmp/ferrite-task016-results.XXXXXX)
for run in 1 2 3; do
  timeout --kill-after=20s 60s python3 -B tests/differential/redis_compat.py \
    --ferrite "$CARGO_TARGET_DIR/release/ferrite-kv" \
    --redis "$REDIS_SERVER" > "$results_dir/run-$run.json" || {
      cat "$results_dir/run-$run.json"
      exit 1
    }
done
cmp "$results_dir/run-1.json" "$results_dir/run-2.json"
cmp "$results_dir/run-1.json" "$results_dir/run-3.json"
```

For an individual failure, use the JSON section, case name, seed and
one-based operation index to locate the case or regenerate its command
sequence. Comparison failures include the request and exact reply frames
in base64. Incomplete and malformed replies include the bytes captured by
the bounded parser. Current reports include the source checkout revision,
the absolute resolved path of the FerriteKV executable used for invocation,
and its SHA-256. The revision identifies the source checkout; the executable
hash identifies the tested binary. The harness does not independently prove
that an arbitrary supplied binary was built from that revision. The documented
release-build procedure establishes the intended relationship for a reproduced
campaign, but is not cryptographic source-to-binary attestation. Reports also
record the Redis version, host and tool versions, category and command counts,
and workload and final-state digests. Keep the results directory outside the
checkout.

## Isolation and comparison

Each campaign starts four fresh pairs of children, one for the explicit
cases and one per seed, with separate temporary working directories.
The runner removes `FERRITE_SHARD_COUNT` from each FerriteKV child's
environment so the campaign always uses the default 16-shard topology.
FerriteKV logs its OS-assigned IPv4 loopback port. Redis 6 requires a
concrete port, so the runner reserves a free loopback port and releases it
immediately before launch. The runner waits for its own Redis process's
readiness announcement. A failure to bind or start aborts the run. The
runner checks Redis's reported process ID on every connection and checks
both servers for a positive PING and an empty database at startup. Redis
runs with one database, protected mode, empty `save`, and `appendonly no`.
The persistence settings are verified over RESP2 before the cases begin.
Once each stream has received its expected replies, the runner half-closes
its write side and checks for EOF to catch extra replies. It closes
sockets before terminating its children, waits for clean exit, and checks
that neither child wrote files in its working directory.

The client encodes byte arguments as RESP2 arrays of counted bulk
strings. The independent parser retains simple, error, integer, bulk,
null bulk, and array types and captures wire bytes. The parser limits
headers to 256 bytes, bulk payloads to 1 MiB, each reply to 2 MiB, and
arrays to 32 elements with depth bounded at four (root depth zero).
Read-ahead is limited to one 8 KiB socket read beyond the current need.
Each send-and-read exchange shares a five-second deadline per server.
Startup and graceful process wait have five-second deadlines. Forced
shutdown is reported as a failure.

Explicit cases check ordinary, empty, case-sensitive, and binary values,
including every byte value and 64 KiB and 1 MiB replacements. They check
missing keys, overwrites, duplicate deletion and existence counts, and
database size. A mixed pipeline sends complete frames in one socket send
operation and verifies reply order and recovery from command errors. A
binary ECHO frame is sent in separate chunks across header and payload
boundaries. TCP may combine or split these writes during delivery.
Cross-connection checks wait for both mutation replies before reading from
another connection. Reconnection checks observe the same database.

Generator version 1 uses Python's `random.Random` with three fixed seeds,
1,000 sequential operations per seed, 32 keys of up to seven bytes, up to
six key arguments, and values of zero to 512 bytes. The pool includes an
empty key, case variants, and keys containing NUL, CRLF, and invalid UTF-8.
The generator's 12 equally likely branches assign four to SET, three to
GET, two to DEL, two to EXISTS, and one to DBSIZE. One EXISTS branch
repeats a key. The maximum generated live payload is under 17 KiB.
An independent dictionary supplies expected typed replies for both
servers. After each seed, GET verifies every key in the universe and an
exact DBSIZE rules out extra keys. The request digest hashes the
concatenated generated RESP2 request frames. The final-state digest hashes
the present key/value pairs in byte-sorted key order, encoded as RESP2
arrays.

| Class | Rule |
| --- | --- |
| A | Both typed replies match the explicit or model-derived expectation exactly. |
| B | Wrong arity must produce the exact error pair for the named command. FerriteKV uses `ERR wrong number of arguments for COMMAND` and Redis 6.0.16 uses `ERR wrong number of arguments for 'command' command`. |
| C | `SET key replacement NX` on an existing key returns a FerriteKV unsupported-options error and Redis null bulk. `TYPE key` on a populated string key returns a FerriteKV unsupported-command error and Redis simple string `string`. |
| D | A comparison violates its declared rule or extra reply bytes arrive. The campaign exits nonzero. |
| E | Startup, transport, parsing, cleanup, or harness failure prevents reliable verification. The campaign exits nonzero. |

The class C expectations are checked independently and excluded from the
compatibility match totals. FerriteKV's documented framing, admission,
and lifecycle limits bound the workload. The campaign covers one Redis
build, one local platform, and controlled sequential or causally ordered
operations. It leaves malformed requests, resource exhaustion, broad
client compatibility, and arbitrary concurrent mutation histories outside
its scope. Task #013–015 provide separate concurrency evidence. There
are no timing or throughput measurements.

## Original Task #016 recorded environment and results

The release build used revision
`40e117f3bf5c69eabb013addb4000aa73ca35e58`, rustc
`1.100.1 (20ddd0171 2026-11-25)`, and Cargo
`1.100.1 (3acc79c0c 2026-11-05)`. The host ran Ubuntu 22.04.5 LTS,
Linux 6.8.0-149-generic x86_64 with glibc 2.35, and Python 3.10.12.
Redis 6.0.16 reported 64-bit, jemalloc 5.2.1 and build
`d6ed09173b889769`. Both extracted packages are amd64 Ubuntu
`5:6.0.16-1ubuntu1.2`.

| Package | SHA-256 |
| --- | --- |
| `redis-server` | `73b290ff8e6ba230f29841a5d7effe72bb4537766b9f109d4a4b1e620f57b93e` |
| `redis-tools` | `58f0080318ac7eafb6338bab5f91e82de507cacf9bfa48b82e0faf595f1a075b` |

| Run | A | B | C | D | E | Total | Children reaped |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 3,164 | 10 | 2 | 0 | 0 | 3,176 | 8 |
| 2 | 3,164 | 10 | 2 | 0 | 0 | 3,176 | 8 |
| 3 | 3,164 | 10 | 2 | 0 | 0 | 3,176 | 8 |

The three JSON reports were byte-for-byte identical. Each contained 77
explicit comparisons, 3,000 generated comparisons and 99 final-state
comparisons. The 11 harness self-tests passed under optimized Python,
including rejection of bad replies, lost or extra replies and
unapproved errors.

These are the original Task #016 results, recorded before executable
provenance was added. They do not include a FerriteKV executable path or
checksum; the Task #016A checksum below applies only to the new verification.

| Seed | Generated exact | Final exact | Final DBSIZE | Generated request SHA-256 |
| --- | ---: | ---: | ---: | --- |
| 16 | 1,000 | 33 | 18 | `ccc3de122914b240a4985705564546f5060d2024aaa60a44259e7606e537aa87` |
| 1601 | 1,000 | 33 | 10 | `f42de2b5b39f482713a0d9954a56d49f9439871efbe8c46e00a94abdba5458eb` |
| 1602 | 1,000 | 33 | 7 | `ca6302ae8bf00d9908ca5552173889bb46f9047f8a3ec7f289a16fcd0741d065` |

## Task #016A provenance-aware verification

Two fresh campaigns used the documented locked offline release build and
the same binary. Both reports recorded the source checkout revision,
resolved invocation path and FerriteKV executable SHA-256 shown here.
The reports were byte-for-byte identical and retained the original workload
and final-state digests. The executable hash was independently confirmed
with `sha256sum`.

| Executable path | SHA-256 |
| --- | --- |
| `/tmp/ferrite-kv-task016-target/release/ferrite-kv` | `cef60608a21d0274eb00f076f7bb81f74449fa49df47a72620f606d5aced3cbd` |

| Run | A | B | C | D | E | Total | Children reaped |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 3,164 | 10 | 2 | 0 | 0 | 3,176 | 8 |
| 2 | 3,164 | 10 | 2 | 0 | 0 | 3,176 | 8 |

All 13 harness self-tests passed under optimized Python. The three
generated request digests and final database sizes matched the original
results above. This records the new executable identity without attributing
it to the earlier Task #016 campaigns.

## Task #017B1 selector regression

One complete correctness campaign ran with
`FERRITE_SHARD_COUNT=invalid` in the parent environment. It used Redis
6.0.16 (build `d6ed09173b889769`) via the extracted `redis-server` symlink.
The harness reaped four FerriteKV and four Redis children cleanly.

| A | B | C | D | E | Total |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 3,164 | 10 | 2 | 0 | 0 | 3,176 |

All generator digests and final database sizes matched the original
results. The final entries digests and per-command counts also matched
the Task #016A reports. All 14 optimized Python self-tests passed both
with the normal environment and with the invalid inherited selector.

The locked offline release build used the Task #017B1 working tree based on
`21ec5d1059908ecd2a13b67af4afc3ad43f65a9a`. The campaign report records
that base revision, the resolved executable path
`/tmp/ferrite-kv-task016-target/release/ferrite-kv` and its independently
verified SHA-256
`a26716fab95e36ea75ff97956db548da32628b1267630e197e20b59c5962bf1d`.

## References

The FerriteKV command and resource boundary is described in the
[protocol guide](../../docs/PROTOCOL.md). The Redis documentation
describes the command and wire contracts. The Redis environment above
applies to the packaged build.

- [Redis RESP specification](https://redis.io/docs/latest/develop/reference/protocol-spec/)
- [PING](https://redis.io/docs/latest/commands/ping/), [ECHO](https://redis.io/docs/latest/commands/echo/)
- [SET](https://redis.io/docs/latest/commands/set/), [GET](https://redis.io/docs/latest/commands/get/)
- [DEL](https://redis.io/docs/latest/commands/del/), [EXISTS](https://redis.io/docs/latest/commands/exists/), [DBSIZE](https://redis.io/docs/latest/commands/dbsize/), [TYPE](https://redis.io/docs/latest/commands/type/)
- [Redis 6.0.16 command dispatch and arity source](https://github.com/redis/redis/blob/6.0.16/src/server.c)
- [Redis 6.0.16 configuration reference](https://github.com/redis/redis/blob/6.0.16/redis.conf)

## M3 expiration correctness

Run the unchanged M2 campaign above and the focused M3 runner against the
same locked release build. Verify the actual reference executable reports
Redis 6.0.16 before running either campaign. The expiration runner also
enforces this version itself. Preserve the Redis symlink invocation path.
Use a fresh persistent directory outside the repository for M3E evidence.
For example, from the repository root with the cached dependencies and
loopback permissions:

```sh
set -e
export REDIS_SERVER=/absolute/path/to/redis-server
cargo build --locked --offline --release
"$REDIS_SERVER" --version
python3 -B -m unittest discover -s tests/differential -v
python3 -OB -m unittest discover -s tests/differential -v
results_dir=$(mktemp -d ~/Developer/ferrite-evidence/m3e-correctness.XXXXXX)
for run in 1 2 3; do
  timeout --kill-after=20s 60s python3 -B tests/differential/redis_compat.py \
    --ferrite target/release/ferrite-kv --redis "$REDIS_SERVER" \
    > "$results_dir/m2-run-$run.json"
done
cmp "$results_dir/m2-run-1.json" "$results_dir/m2-run-2.json"
cmp "$results_dir/m2-run-1.json" "$results_dir/m2-run-3.json"
timeout --kill-after=20s 60s python3 -B tests/differential/redis_expiration.py \
  --ferrite target/release/ferrite-kv --redis "$REDIS_SERVER" \
  > "$results_dir/expiration.json"
```

Retain the executed commands, revision and working-tree status, tool and
reference versions, executable and harness checksums, original JSON reports
and a checksum manifest. The M2 reports retain their original aggregate
and workload digest schema. The expiration report also records every
compared request and reply frame in base64 and each server's monotonic
observation bracket. The reference executable's resolved path and digest
are recorded alongside its invocation name. Review a failed report before
retrying and retain any failed campaign evidence.

The expiration runner reuses the existing isolated process lifecycle,
RESP2 parser, connection identity checks and cleanup. A fresh pair performs
arity and integer grammar checks, missing and permanent states, positive
assignment, renewal and shortening, plain SET deadline clearing, immediate
zero and negative deletion, binary keys and values, ordered pipelines and
cross-connection observations. Positive durations range from 90 to 240
seconds. Classes A through E retain the M2 definitions. A separate class T
counts a TTL comparison only when both integer replies independently fall
within their server's bracket.

For a duration N, sample monotonic time before sending the assignment
(or its enclosing pipeline) and after receiving the later TTL reply.
Round elapsed time up to milliseconds and add one millisecond for
quantization, giving E. Each exact integer reply must lie in
`[floor((1000*N-E+500)/1000), N]`. A negative elapsed interval or E
at least the duration is inconclusive and fails the campaign as class E.
The bracket assumes a stable wall clock relative to monotonic time during
the observation. The servers need no shared tick or identical TTL result.
The timestamps serve correctness constraints only.

Intentional compatibility boundaries are described in the
[expiration contract](../../docs/EXPIRATION.md). The signed multiplication
and deadline-addition overflow cases and signed extremes stay in
deterministic FerriteKV tests because historical Redis signed arithmetic
outside its valid range cannot establish a reference. Exact millisecond
and rounding boundaries are tested there as well. FerriteKV counts exact
live DBSIZE while Redis can count expired residents awaiting cleanup.
The differential uses DBSIZE only in controlled states with far-future
deadlines or explicitly removed keys. Static FerriteKV error wording,
its process-local nondecreasing clock floor, excluded command options
and unsupported commands remain documented differences. The comparisons
establish finite command correctness evidence on one host and Redis build.
They make no performance, reclamation latency or clock-jump parity claim.
