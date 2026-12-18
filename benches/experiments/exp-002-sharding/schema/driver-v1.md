# EXP-002 driver-v1

The driver writes one UTF-8 JSON object followed by LF on stdout. It
writes human-readable diagnostics on stderr. Exit status 0 accompanies a
complete valid record. Invalid configuration or execution exits nonzero.
A crash, external kill, stdout failure, truncation, multiple records, or
missing required fields makes a run incomplete or invalid. A supervisor
must require both exit status 0 and a valid record before accepting any
measurement. The maximum v1 record is under 3 MiB at 128 clients and
300 measurement seconds.

Numbers are JSON integers. Unless otherwise constrained, counts, elapsed
nanoseconds, and the seed use unsigned 64-bit range 0 through
18,446,744,073,709,551,615. Use an integer-capable decoder rather than
rounding values to binary64. There are no NaN or infinity values.
Count pairs are always `[GET, SET]`. A fingerprint is exactly 16 lowercase
hex digits. Object member order carries no meaning.

## Root fields

| Field | Contract |
| --- | --- |
| `schema` | String `exp002-driver-v1`. |
| `configuration` | Configuration object or null on CLI validation failure. |
| `status` | `valid` after successful reconciliation and metric checks, or `invalid`. |
| `correctness` | `verified` on valid records, `unverified` on invalid records. Verified means a full initial and final sweep, exact DBSIZE and successful stream and oracle reconciliation. |
| `errors`, `timeouts` | Both zero if valid. An invalid record has one primary fault event, in exactly one counter. Peers aborted on failure can have unknown outcomes and do not add fault events. |
| `failure` | Failure object if invalid, null if valid. |
| `workload` | Workload object if valid, null if invalid. |
| `warmup`, `cohort` | Count pairs of successful operations over all clients for each phase if valid, null if invalid. The cohort is the timed phase in measure mode and fixed-count variant phase in smoke. |
| `clients` | Ordered array of client objects if valid, null if invalid. |
| `measurement` | Measurement object only for valid measure mode, null for smoke and invalid records. |

The configuration object echoes `mode` (`smoke` or `measure`), `server`
(canonical numeric socket address), `clients` (1/16/64/128), `workers`
(4/8), `mix` (`100/0`, `95/5`, `50/50`), `distribution` (`uniform`
or `hot`), `seed` (u64), `warmup_seconds`, `measurement_seconds`,
`pipeline_depth` (1), and `tcp_nodelay` (true). Durations are integer
seconds. Smoke requires both to be zero and a mixed workload. Measure
requires each to be in 1–300 and restricts hot workloads to 64/128 clients.

The failure object holds `phase` (`configuration`, `runtime`, `setup`,
`client_connect`, `prepare_workload`, `warmup`, `cohort`,
`final_verification`, or `metrics`), `code` (a driver-defined ASCII
identifier), `cleanup_complete` (boolean), `client_id` (nullable valid
ID), `operation` (nullable `get` or `set`), `key_index` (nullable
integer 0–32,767), and `write_attempted` (nullable boolean).
`write_attempted` refers to the first polled write on the reported
workload operation. It makes no claim about bytes delivered or server
mutation. `cleanup_complete` indicates the driver's bounded join found
all phase tasks exited, or there were no phase tasks to join. The code is
diagnostic. Treat every code as invalid rather than classifying one as
an accepted run. Failure records contain no partial experimental metrics.

## Workload identity and per-client counts

The workload object includes:

- `generator`: `splitmix64-block20-v1`.
- `fingerprint_algorithm`: `fnv1a64-v1`.
- `fingerprint`: the run fingerprint over the ordered client fingerprints.
- `key_count`: 32768.
- `key_bytes`: 16.
- `value_bytes`: 256.
- `logical_payload_bytes`: 8912896.
- `sequence_length_per_client`: 163840 for measure, 40 for smoke.

The [workload specification](../README.md#dataset-and-deterministic-streams)
defines seed derivation, stream encoding, fingerprint byte order, and
phase reset semantics. Match fingerprints only for equivalent workload
identity inputs and sequence lengths. They identify precomputed streams.
Issued prefixes and their cycle counts can differ. Artifact integrity
requires independent cryptographic checksums.

The client array has one object per zero-based client ID in ascending
order. Each object has `id`, `fingerprint`, `warmup`, `cohort`, and
`completion`. Both phase objects contain `attempted` and `successful`
count pairs, `consumed` (sum of successful GET and SET counts),
`full_cycles` (integer division of consumed by sequence length), and
`next_index` (remainder). Each phase starts at descriptor zero.
A valid run has matching attempted and successful counts. In smoke,
each client consumes exactly 40 operations per phase, with SET count
twice the configured block count. `completion` is null in smoke and
contains the completion-count fields below in measure mode. Per-client
histograms are merged internally and only the aggregate histograms
are serialized.

## Measurements

The measurement object has fixed metadata:

- `timing`: `monotonic-parse-v1`.
- `window_interval`: `[start,deadline)`.
- `drain_interval`: `[deadline,drain_end)`.
- `drain_seconds`: 5.
- `histogram_layout`: `integer-ns-log64-v1`.
- `histogram_bucket_count`: 1739.
- `histogram_max_ns`: 5000000000.

It also has the completion fields `in_window`, `late` and
`per_second`, and a `latency` object. The per-client completion objects
have only the three completion fields. `in_window` and `late` are count
pairs. `per_second` has `measurement_seconds + drain_seconds` count pairs.
Index `i` covers parse completions in the half-open second range
`[start + i seconds, start + (i + 1) seconds)`.
Indices before `measurement_seconds` are within-window bins. All later
indices are drain bins. The timestamp is taken on complete parsing and
classification requires subsequent successful semantic and boundary
validation. The run must have at least one within-window completion.
Compute the primary rate as the integer numerator `sum(in_window)`
over the denominator `configuration.measurement_seconds` in seconds.
The driver emits no rounded rate and no wall-clock timestamps.

The `latency` object has `all`, `get` and `set` histograms over
responses from both completion classes. A histogram has `count`,
`sum_ns`, `min_ns`, `max_ns`, `p50_ns`, `p95_ns`, `p99_ns`, and
`buckets`. The sparse array `buckets` holds strictly increasing
`[bucket_index, positive_count]` pairs. Omitted indices imply zero.
Empty histograms use count and sum zero, null extrema and percentiles,
and an empty bucket list. Extrema and sum are calculated from the
integer nanosecond observations.

For latency `n` from 0 through 63, the index and both bucket endpoints
are `n`. For larger `n`, let `e = floor(log2(n))` and
`w = 2^(e - 6)`. Set `j = floor(n / w) - 64`. The index is
`64 * (e - 5) + j` and its inclusive bounds are
`[(64 + j) * w, min(5000000000, (65 + j) * w - 1)]`.
Indices run from 0 through 1738. For nonempty distributions percentile
`p` chooses nearest rank `ceil(p * count / 100)` (one-based) and
reports the corresponding bucket's inclusive upper bound. This bound
can exceed the exact maximum. Error is zero in exact buckets and upward
by at most `w - 1` elsewhere. Compatible histograms use the same
layout, bounds and units. Merging sums bucket counts and sample sums
with checked unsigned arithmetic, and keeps the least and greatest
nonempty extrema. Overflow and out-of-domain samples invalidate the run.

## Supervisor validation

1. Enforce the output size and UTF-8 JSON envelope, reject duplicate
   members, check field types, ranges and mode-dependent presence, and
   compare the echoed configuration with the invocation. Any nonzero
   exit, invalid status, or incomplete output invalidates the run.
2. Validate the dataset fields, workload versions, fingerprints,
   client ID ordering and workload identity against the requested input.
   Verify the cycle and next-index arithmetic. For each phase, sum the
   client successful pairs and compare with the corresponding root pair.
   Check that attempted and successful pairs agree for each client.
3. For measure mode, check that each client's completion pairs sum to its
   successful cohort pair, and that its within-window and late bin
   slices separately sum to those pairs. Sum completion fields
   componentwise over clients and compare them with the measurement
   object. Enforce the nonempty within-window count before computing a rate.
4. Check that histogram counts match the cohort totals and their
   operation-specific counts. For each histogram, sum its buckets and
   check count, exact extrema placement, empty semantics, bounds for
   the sample sum implied by the bucket ranges, and the reported
   nearest-rank percentile endpoints. Check that aggregate buckets and
   sum equal GET plus SET, with aggregate extrema the corresponding
   minimum and maximum across nonempty operation histograms.
5. Treat smoke as correctness evidence only. Qualify the host and the
   executable, record effective shard and server worker counts, enforce
   the external run deadline, and preserve cryptographic artifact
   checksums separately. The driver TCP protocol cannot attest to those
   facts or to repository cleanliness.
