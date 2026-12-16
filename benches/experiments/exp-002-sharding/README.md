# EXP-002 — Storage shard count over loopback TCP

EXP-002 will evaluate how a fixed startup shard count affects FerriteKV's
end-to-end TCP performance. All primary runs use the same executable and
storage architecture. The one-shard control still routes keys and uses
the current accounting protocol. Historical single-lock comparisons
belong to a separate experiment. Store routing stays randomized across
server processes, so matching logical key streams can produce different
shard placements.

The primary design has four shard counts (1, 4, 16, 64), four client counts
(1, 16, 64, 128), and three GET/SET mixes (100/0, 95/5, 50/50). Uniform
runs cover the full factorial matrix. Hot-key runs add the three mixes at
64 clients across all four shard counts. This gives 60 primary
configurations, five repetition blocks, and 300 measured runs. The pilot
also supports a hot-key workload at 128 clients. The frozen TCP conditions
are loopback, pipeline depth one and TCP_NODELAY. Initial worker counts
are 16 on the server and four on the driver. The driver also supports
eight for pilot qualification.

Task #017B2A implements the deterministic Rust driver and its correctness
checks. Task #017B2B adds the experiment supervisor and correctness-only
verification. Task #017B2C adds retained-evidence admission and the
[analysis methodology and tools](METHODOLOGY.md). Task #017C1A adds
[qualification records, thresholds and the operator procedure](schema/qualification-v1.md).
The first sealed pilot failed qualification. [ENG-015](schema/qualification-v2.md)
corrects thermal diagnostics for future pilots and preserves the original
decision on replay. [ENG-016](schema/qualification-v3.md) requires a
sealed two-minute passive observation after descriptor preparation and a
fresh guard before the first server spawn of each working session.
Host qualification, launch-budget feasibility and independent review
remain outstanding. Primary execution and public reporting remain disabled.

## Supervisor

The Python 3.10+ standard-library supervisor separates frozen configuration
and scheduling, process lifecycle, driver-record admission, source and host
provenance, and evidence publication. The
[results-v1 schema](schema/results-v1.md) specifies record contents,
checksums, platform requirements and crash behavior.

### Validate and export

From the repository root:

```sh
experiment=benches/experiments/exp-002-sharding
bash "$experiment/reproduce.sh" validate
plan_dir=$(mktemp -d /tmp/ferrite-exp002-plans.XXXXXX)
bash "$experiment/reproduce.sh" export "$plan_dir"
sha256sum "$plan_dir/"*.schedule.json
```

`run.py validate --config FILE` validates and prints the canonical
configuration and schedule SHA-256, plan ID, and logical run count.
`run.py export --config FILE --output FILE` also writes the canonical
schedule using exclusive publication. These operations launch no child
processes. An invocation of `run.py` requires a subcommand.
`reproduce.sh` defaults to validation.

The two configuration files declare schema, campaign mode, schedule and
block seeds, warm-up and measurement durations, cooldown, worker counts,
and resource policy. Matrix values come from the versioned plan. Unknown,
missing and duplicate fields, incorrect types, non-integer JSON numbers,
and values outside the frozen design are rejected. Warm-up is 5 s in
both plans. Pilot measurement is 10 s and provisional primary measurement
is 20 s. Both have a minimum cooldown of 5 s. Server workers are 16 and
driver workers are four, with explicit eight-worker pilot diagnostics.

### Frozen order

The primary schedule has 48 uniform and 12 hot configurations in each of
five blocks. Each block contains 15 contiguous matched groups of four
shard counts. Block seeds are 200201 through 200205. The schedule seed is
200299. Schedule version `splitmix64-fisher-yates-cyclic-v1` uses one
SplitMix64 stream, with the wrapping arithmetic and rejection sampler
specified under [deterministic streams](#dataset-and-deterministic-streams).
Fisher–Yates visits indices from the end down to one and swaps each index
with a draw bounded by that index plus one. The exact draw order is:

1. Enumerate uniform groups by clients `1, 16, 64, 128`, then GET/SET mix
   `100/0, 95/5, 50/50` within each count. Append the three 64-client hot
   groups in mix order.
2. Shuffle `[1, 4, 16, 64]` once per group in that enumeration order.
3. For each block, shuffle the original 15-group enumeration. Blocks 1–4
   use the group's stored shard permutation with a left rotation of
   0–3 positions respectively.
4. In block 5, after drawing its group order, shuffle `[1, 4, 16, 64]`
   separately for each group, consuming draws in that block's group order.

Each shard count occupies each within-group position exactly once in
blocks 1–4. An invariant check verifies the full matrix, block/group
membership, stable identities and balance independently of the shuffler.
The exported schedule is frozen before execution and read directly on resume.

The pilot uses workload seed 200200. Its base order is P1 through P8,
each at four driver workers. The six diagnostic slots follow in the order
shown below. The base P4 and P5 slots are the four-worker halves of their
first matched repetitions.

| Case | Shards | Clients | GET/SET | Distribution |
| --- | ---: | ---: | --- | --- |
| P1 | 1 | 1 | 100/0 | Uniform |
| P2 | 16 | 1 | 100/0 | Uniform |
| P3 | 1 | 64 | 100/0 | Uniform |
| P4 | 16 | 64 | 100/0 | Uniform |
| P5 | 64 | 128 | 100/0 | Uniform |
| P6 | 1 | 64 | 50/50 | Uniform |
| P7 | 16 | 64 | 95/5 | Hot |
| P8 | 64 | 128 | 50/50 | Hot |

| Pilot slot | Case | Matched repetition | Driver workers |
| ---: | --- | ---: | ---: |
| 9 | P4 | 1 | 8 |
| 10 | P5 | 1 | 8 |
| 11 | P4 | 2 | 8 |
| 12 | P4 | 2 | 4 |
| 13 | P5 | 2 | 8 |
| 14 | P5 | 2 | 4 |

### Correctness-only execution and evidence review

Build the cached release binaries using the commands in
[Build and correctness verification](#build-and-correctness-verification).
Then run:

```sh
experiment=benches/experiments/exp-002-sharding
export CARGO_TARGET_DIR=/tmp/ferrite-kv-task016-target
evidence_dir=$(mktemp -d /tmp/ferrite-exp002-smoke.XXXXXX)
bash "$experiment/reproduce.sh" smoke "$evidence_dir"
```

The first output record names the exclusive campaign directory. Use its
path as `CAMPAIGN` in `run.py verify --campaign CAMPAIGN` or
`run.py resume --campaign CAMPAIGN`. The direct smoke command is
`run.py smoke --output-root DIR --server FILE --driver FILE`. The
output parent must already exist and must be external to the repository
and the historical evidence tree. The two smoke runs use shard counts
1 and 64 with 16 clients, uniform 95/5, seed 200200, and four driver
workers. Both durations are zero. Success requires a full verification
report with `measurement: null`. Smoke records capture the development
working-tree state and carry `performance_eligible: false`.

For each attempt, the supervisor starts a fresh server with the frozen
settings and checks the actual bound address, storage shards and observed
worker count. On Linux it matches the listening inode to the live
server process before connecting and verifies independent PING and
empty DBSIZE. It then runs a fresh driver, bounds both output pipes and
admits a report only after checking its invocation, deterministic
fingerprints, dataset, correctness, counts and mode-specific fields.
The supervisor sends SIGTERM to the owned server after the driver exits
and reaps both processes. An attempt requiring SIGKILL is invalid.

The immutable manifest records the source revision, branch, upstream and
dirty source inventory, executable paths and streaming SHA-256 hashes,
lockfile, versions, and the recorded build procedure. A source revision
identifies a Git snapshot. Executable hashes identify the byte contents
used. The build procedure is a recipe recorded alongside the binaries
and a build-environment observation. Cryptographic build attestation
would require a separately verified chain linking inputs, builder and
outputs. The supervisor supplies the recorded recipe and byte identity.

The supervisor records host limits, load, memory, disk, CPU topology and
affinity, frequency and power policy, and optional thermal observations
using read-only interfaces. Observations include sampled server and driver
RSS and can miss peaks. Unavailable measurements are explicit. The 3 GiB
free-disk stop floor applies to development and campaign work. The
preferred 10 GiB free-disk margin for primary execution and 250 MiB raw
evidence budget are provisional planning values. Smoke uses the 3 GiB floor and
[retained storage policy](schema/results-v1.md#retained-storage-admission). Record sizes, sampling, cooldown, warm-up,
measurement duration, worker capacity, shared client/server CPU
contention and thermal behavior all need pilot qualification. Throughput
alone cannot establish server saturation.

### Interruption, suspension and authorization

SIGINT or SIGTERM requests bounded cleanup and a durable interrupted
outcome. Place a file named `SUSPEND` in the campaign directory to request
observable environmental suspension. The evidence schema specifies which
failures require investigation and what is required to resume. Successful
runs in the active generation are skipped. After a resource-invalid
attempt, remove the suspension marker if present, resolve the resource
condition and supply `resume --replace-group GROUP --reason TEXT`
with `--campaign CAMPAIGN`. This records replacement of the complete
matched group and retains its previous generation. A start with an
unknown terminal state blocks automated resume. The supervisor never uses
a stored PID to recover ownership.

Only an explicitly approved pilot can run. The
[operator procedure](schema/qualification-v1.md#operator-procedure) requires
a new isolated release build, an exact exported policy, a named approval,
the approved external destination and matching live identities. Timed
resume also requires the original approval. The shell wrapper has no
timed launch route. Primary execution and public primary estimates remain
disabled. See the [frozen contrasts and research references](METHODOLOGY.md)
for the separate research analysis.

| Exit | Meaning |
| ---: | --- |
| 0 | Requested validation, exclusive export, integrity review or correctness execution succeeded. Integrity review can succeed for preserved failure evidence. |
| 1 | Attempt or resource preflight failed. |
| 2 | Invalid invocation, identity or evidence, blocked authorization, or an artifact/tool error. |
| 130 | Interrupted execution with a recorded session outcome when persistence succeeded. |

The integrated verification suite uses fake processes for failure
scenarios and checks the real release executables in the two smoke cases.
Run the supervisor unit tests with normal and optimized Python:

```sh
python3 -B -m unittest discover -s benches/experiments/exp-002-sharding/tests -v
python3 -OB -m unittest discover -s benches/experiments/exp-002-sharding/tests -v
```

## Build and correctness verification

From the repository root with cached dependencies and loopback socket access:

```sh
export CARGO_TARGET_DIR=/tmp/ferrite-kv-task016-target
cargo test --locked --offline --example exp002
cargo build --locked --offline --release
cargo build --locked --offline --release --example exp002
```

For a correctness-only check, launch a fresh, explicitly owned server in a
separate terminal. Read its actual ephemeral address and effective
shard count from the startup log.

```sh
RUST_LOG=info FERRITE_BIND_ADDR=127.0.0.1:0 FERRITE_SHARD_COUNT=4 \
  TOKIO_WORKER_THREADS=16 "$CARGO_TARGET_DIR/release/ferrite-kv"
```

Set `EXP002_ADDRESS` to the reported numeric endpoint, for example
`127.0.0.1:41253`. Bound the verification externally and stop the owned
server with Ctrl+C after the driver exits.

```sh
timeout 180s "$CARGO_TARGET_DIR/release/examples/exp002" \
  --server "$EXP002_ADDRESS" --clients 16 --mix 95/5 --distribution uniform \
  --seed 200200 --warmup-seconds 0 --measurement-seconds 0 --workers 4 --mode smoke
```

The smoke reports verified correctness and `measurement: null` on success.
It populates all keys, verifies every initial value, executes 40 operations
per client in each phase, then verifies every final value and final
DBSIZE. With 16 clients and 95/5, each phase validates 608 GETs and 32
SETs. The report is a correctness artifact.

## Driver and CLI

The Cargo example only invokes the driver entry point. `config` validates
the CLI, `workload` constructs frames and deterministic streams, `resp`
parses bounded independent responses, `runner` orchestrates client tasks,
`oracle` reconciles values, `metrics` classifies completions and merges
histograms, and `report` emits the [driver-v1 JSON record](schema/driver-v1.md).

Every option takes a separate value, appears once, and may appear in any
order. Integers use canonical unsigned ASCII decimal, including `0`
where permitted. All fields are explicit.

| Option | Values |
| --- | --- |
| `--server` | Numeric loopback socket address and nonzero port. IPv6 requires brackets and scope ID zero. |
| `--mode` | `smoke` for fixed counts, `measure` for timed phases. |
| `--clients` | 1, 16, 64, 128. |
| `--workers` | 4 or 8 Tokio driver workers. |
| `--mix` | `100/0`, `95/5`, `50/50`. Smoke requires a mixed workload. |
| `--distribution` | `uniform` or `hot`. Measured hot runs require 64 or 128 clients. Smoke allows either distribution at any supported client count. |
| `--seed` | Integer from 0 through 2^64−1. Campaign seeds are 200200 for the pilot and 200201 through 200205 for primary repetitions. Seed 200299 drives the primary schedule. |
| `--warmup-seconds`, `--measurement-seconds` | Both 0 in smoke mode. Each 1 through 300 in measure mode. |

The driver expects exclusive use of a fresh server. It checks PING and
initial DBSIZE, sends SETs in ascending order, and verifies every value and
DBSIZE before closing the setup connection. It connects all workload
clients and prepares their buffers before either phase. After both
phases and stream reconciliation a fresh observer verifies all values and
DBSIZE. Using a new observer avoids keeping an idle setup socket open
across the run.

## Dataset and deterministic streams

The 32,768 keys are `k` followed by a 15-digit zero-padded index in
0 through 32,767. Each 256-byte value holds the big-endian u64 key index
in bytes 0–7, the variant in byte 8, and
`(131 * index + 71 * variant + 17 * byte_index) mod 256` in bytes 9–255.
Population and warm-up use variant 0. The operation cohort uses variant 1
for even client IDs and variant 2 for odd IDs. GETs address existing keys
and SETs are same-length overwrites. Logical payload is 8,912,896 bytes.

Version `splitmix64-block20-v1` uses these unsigned 64-bit calculations.
Addition and multiplication wrap modulo 2^64.

```text
gamma = 0x9e3779b97f4a7c15
mix64(x):
    x = (x XOR (x >> 30)) * 0xbf58476d1ce4e5b9
    x = (x XOR (x >> 27)) * 0x94d049bb133111eb
    return x XOR (x >> 31)
identity = mix64(client_id + gamma)
operation_state = mix64(seed XOR identity XOR 0x4f5045524154494f)
key_state       = mix64(seed XOR identity XOR 0x4b45595354524541)
next(state): state += gamma, return mix64(state)
bounded(b): reject outputs below (2^64 mod b), return output mod b
```

For each block, initialize 0, 1 or 10 SET entries followed by GET entries
to length 20. For `i` from 19 down to 1, swap positions `i` and
`bounded(i + 1)` on the operation stream. Draw one key per descriptor
using the separate key stream. Uniform uses `bounded(32768)`. Hot uses
`bounded(5)` first. Draws 0 through 3 choose key 0. Draw 4 chooses
`1 + bounded(32767)`.

Each client in measure mode precomputes 163,840 descriptors. Smoke
precomputes the first 40. The cursor cycles to zero on exhaustion and
resets to zero after the warm-up cohort finishes. Matched inputs reproduce
the same streams across shard counts. Fixed-duration runs can consume
different prefixes and cycle counts. Exact 20-operation block ratios
apply to complete blocks. Partial blocks can change realized mixes.

A descriptor is canonically a little-endian u32 with key index in bits
0–15, operation in bit 16 (GET 0, SET 1), and zeros in bits 17–31.
Each client fingerprint is FNV-1a-64 of ASCII `exp002-descriptors-v1`
followed by a NUL byte and the canonical descriptors. The run fingerprint
hashes ASCII `exp002-clients-v1`, a NUL byte and each client fingerprint
as little-endian u64 in client ID order. Both use offset
`0xcbf29ce484222325` and prime `0x100000001b3`, with XOR before wrapping
multiplication for each byte. These are non-cryptographic fingerprints.

### Golden vectors

| Input | Output |
| --- | --- |
| SplitMix64 state 0, first five outputs | `e220a8397b1dcdaf 6e789e6aa1b965f4 06c45d188009454f f88bb8a8724c81ec 1b39896a51a8749b` |
| Seed 200200, client 0, operation and key states | `8022dd6736c532c3 aafc5555a701a4e9` |
| Seed 200200, client 1, operation and key states | `095e60d4c2a4caf6 72d43dcae77b9c08` |
| Seed 200205, client 127, operation and key states | `689fdd7642b18724 cd630e2b83f87c71` |
| Index 42, variant 2 | Key `k000000000000042`. Value starts `000000000000002a02a5b6c7d8e9fa0b`, ends `8495a6b7c8d9eafb`, and hashes to `21354cc2ed2ed719` under bare FNV-1a-64. |
| Seed 200200, client 0, uniform 95/5 | First two SET offsets are 8 and 35. First two descriptors are `1b110000 4b040000`. Fingerprint is `2683dfd6f0b8588f` for 40 descriptors or `24d05d0a51330011` for 163,840. |
| Seed 200200, client 1, hot 50/50, 163,840 descriptors | `d2f7dbd3c68e1f8d` |
| Seed 200205, client 127, hot 100/0, 163,840 descriptors | `f4d63f3bec101a5a` |
| Seed 200200, 16-client uniform 95/5 smoke | Run fingerprint `d74055293b888f79`. |

## RESP2 and correctness

Setup and verification use a pipeline of at most 32. The workload path
allows at most one outstanding request per socket. The parser accepts
exact PONG and OK simple strings, canonical signed 64-bit integer
headers and exact-length 256-byte binary bulk frames. It limits headers
to 24 bytes including CRLF, and the read-ahead buffer to 8,448 bytes per
connection. Validation checks the expected reply type and content for
each request. A terminal parser or transport fault ends the run.

Between batches and depth-one commands, the driver checks its buffered
bytes and does a nonblocking socket read at idle boundaries. This catches
buffered data and bytes or EOF exposed by socket readiness at those
checks. Delayed arrivals can race a boundary check. After the last
expected reply, each socket is half-closed for writes and checked for
unexpected bytes through EOF under a deadline. The protocol is untagged.
An unsolicited reply can resemble a later expected reply. Count, content
and EOF checks detect extra bytes and mismatches, with response identity
limited to the expected type and payload.

The driver compares every GET byte-for-byte to its allowed key-specific
variant. Warm-up and read-only GETs require variant 0. Per-client
bitsets track acknowledged writes and nonzero variants observed by GET.
After drain, the union must explain all nonzero sightings. In the final
sweep, an untouched key must hold variant 0, a key written by one parity
must hold that variant, and a key written by both parities may hold
either written variant. This is an end-state and observed-value oracle.
It does not establish temporal linearizability, and repeated writes of
identical values can be indistinguishable. Existing concurrency history
tests provide separate evidence.

## Measurement boundaries

A coordinator waits for all ready signals, then gives clients one
monotonic start and deadline per phase. Scheduling can delay when a
client observes the published start. Warm-up drains before the measured
phase starts, and request preparation, network setup and final
reconciliation are outside the measurement interval.

A client checks the issuance deadline immediately before its first
polled async write. Scheduling can intervene between that check and the
write, including socket readiness waits. The elapsed interval begins at
that pre-write timestamp and ends when the full response is parsed.
Semantic and stream-boundary validation must subsequently succeed.
The latency observation excludes that validation work, which still
costs time in the closed-loop operation cycle.

The throughput numerator is the count of validated responses whose
parse timestamps fall in `[start, deadline)`. Divide by the configured
duration. A parse exactly at the deadline goes in the drain class.
Validated drain completions before `deadline + 5 s` contribute to
latency. A parse at or after drain end invalidates the run. The latency
cohort is all validated issued operations, including allowed late
completions. An invalid or incomplete run supplies a failure diagnosis
without accepted measurements.

The workload is closed loop. It is subject to coordinated omission and
uses no synthetic correction. Its results cannot establish open-loop
capacity, production SLOs or general Redis superiority.

## Histogram, memory and deadlines

Each client uses independent aggregate, GET and SET histograms, merged
after the cohort. Observations are integer nanoseconds in 0 through
5,000,000,000. Buckets are exact for 0–63 and use 64 equal-width
subdivisions per power of two from 64 onward. The final bucket is clipped
to the supported maximum. Nearest-rank percentiles report the bucket
upper endpoint, with upward quantization error less than 1/64 of the
true value for positive observations and at most 67,108,863 ns in the
supported domain. Minimum and maximum are exact. The
[schema](schema/driver-v1.md) specifies mapping, empty values and merge
checks. No individual latency samples are retained.

At 128 clients, descriptor elements occupy 80 MiB. The one shared frame
table is 29.25 MiB (36-byte GET plus three 300-byte SET frames per key).
Expected values borrow the precomputed SET payload. Per client the fixed
payloads include 8,448 read-ahead bytes, 16,384 oracle bytes, 41,736
histogram bytes and up to 4,880 per-second count bytes. Aggregate metrics,
setup and observer storage, task/channel bookkeeping, allocator rounding,
thread stacks, and OS socket buffers are additional. These bounds are
buffer payloads rather than measured RSS. The timed path reuses frames,
buffers and counters without per-request logging or serialization.

| Scope | Bound |
| --- | --- |
| Setup | 60 s for connect, PING, empty DBSIZE, frame preparation, population, initial sweep and setup EOF. |
| Connection | 5 s for each socket, also clipped to the enclosing scope. Workload sockets share a 5 s topology deadline. |
| Control, dataset batch or EOF check | Up to 5 s for the entire exchange, clipped to its phase deadline. |
| Workload operation | One deadline up to 5 s from pre-write deadline setup through parsing, clipped to phase drain end. |
| Phase barrier | 10 s from task launch through publication of the phase window. |
| Measurement and warm-up drain | Up to 5 s after the issuance deadline. Smoke caps each fixed-count issuance phase at 60 s with the same drain limit. |
| Final verification | 60 s for workload socket EOF, oracle union, fresh observer connection, final sweep, DBSIZE and observer EOF. |
| Failure cleanup | Abort peers and join for up to 5 s. Runtime shutdown has its own 5 s bound. |

The driver owns its connections and tasks. A transport, validation,
coordination or metric error invalidates the run and triggers bounded
peer cleanup where applicable. The supervisor owns server process
lifecycle, external deadlines, provenance, effective server settings,
host qualification, artifact checksums and campaign acceptance.
