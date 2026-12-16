# EXP-002 research and analysis protocol

EXP-002 asks how storage shard count affects end-to-end throughput and
response latency, and how those effects vary with client concurrency,
GET/SET mix and key skew. The system is one FerriteKV build with
configurable storage sharding, Tokio networking and a separate storage
accounting lock. The control uses that architecture at one shard.
The historical single-mutex revision belongs to a different comparison.

The [experiment plan](README.md) fixes the 32,768-key dataset, 16-byte keys,
256-byte values, transport, socket options, worker defaults, workloads,
seeds, timing and deterministic scheduling. Primary configurations are
the 48 uniform combinations and 12 hot-key combinations at 64 clients.
Each of five blocks contains one run of each of the 60 configurations.
A fresh server, fresh driver and randomized shard routing are used for
each run. The independent experimental observation is a completed
run; paired effects use one contrast per repetition block. The finite
blocks can still share environmental conditions and show temporal
dependence.

The driver sets up and checks every key before workload execution,
validates typed replies and GET value bytes, and reconciles all keys
and DBSIZE at the end. It precomputes operation and key streams with
separate SplitMix64 states. Within each 20-descriptor block it shuffles
the prescribed operation mix. Matching inputs reproduce prepared
descriptors. The consumed prefixes and realized partial-block mixes can
differ. The complete rules are in [driver-v1](schema/driver-v1.md).

## Evidence and reproduction

The [results contract](schema/results-v1.md) defines versioned retained
storage admission, immutable plans, journal replay, artifact hashes,
session seals and explicit whole-group replacement. Analysis validates
the current tree under a shared advisory lock. It checks file identities
before and after replay, validates source and executable records and
their boundary digests, regenerates the exact schedule, and invokes the
same driver admission rules the supervisor uses. The analyzer needs
neither the original checkout nor the original executables to inspect
recorded historical provenance. Optional `--verify-current-executables`
checks the binaries at the recorded paths against their recorded hashes,
sizes, device and inode. Files copied to another machine can still be
historical evidence. Checksums and advisory locks establish local
consistency under the stated filesystem assumptions. They cannot
authenticate a claimed revision, build, operating conditions, executable
use, or qualification after the original environment is lost. A party
able to rewrite an entire campaign can regenerate its checksums.

From the repository root with Python 3.10 or later:

```sh
experiment=benches/experiments/exp-002-sharding
python3 -B "$experiment/analyze.py" validate --campaign "$CAMPAIGN"
python3 -B "$experiment/analyze.py" validate --campaign "$CAMPAIGN" --output "$NEW_REPORT_DIR"
```

`validate` reports completeness and remaining logical runs for sealed
evidence. A torn or unsealed attempt fails validation. Valid and failed
runs in old generations remain in the audit. For estimates, require the
active journal generation for each matched group and all four shard
counts therein, the prescribed block seed and workload, and exactly 300
active eligible logical runs. Replacements contribute once per logical
run. Performance does not affect inclusion.

Smoke, pilot, synthetic tests, incomplete primary campaigns and qualified
primary campaigns are distinct evidence classes. Smoke has a null
measurement. Pilot diagnostics use only the pilot plan. New pilots bind the
[qualification records](schema/qualification-v3.md) at creation. Primary
authorization validation requires an independently recomputed real PASS.
Public primary reporting and execution remain disabled. A complete marked synthetic primary
fixture exercises all analysis stages through test code. Its build
evidence kind and output labels explicitly identify fabricated test data.
Synthetic fixture fingerprints are checked against the accepted Rust
`Sequence::generate` at measure length. Tests use these expected
fingerprints to exercise the report checker without reconstructing every
full descriptor stream on each test pass. Public validation independently
reconstructs stream identities.

The analysis destination's parent must exist and the destination must be
new and outside the source campaign. A finished snapshot contains a
`SHA256SUMS` index covering all emitted files. An interrupted
publication may leave a partial output directory, which can be inspected
or kept separately. A fresh output directory is required for a retry.

## Estimands and conventions

Throughput is the count of validated responses with parse timestamps
inside the common half-open measurement window divided by the configured
seconds, in operations per second. This applies to the aggregate, GET
and SET rates. Each measured cohort starts after warm-up drains and the
driver publishes a common start and deadline. Late successful responses
in the eligible drain enter completion and latency counts but contribute
nothing to the throughput numerator. Late fraction divides the late
count by all completed cohort operations. Per-second output includes
the measured bins followed by five explicitly marked drain bins. The
rate estimator gives the configured window equal duration across runs.
Request construction, setup and final verification are outside it.

Latency starts just before the first polled write and ends on complete
parse of a subsequently validated reply. Each report supplies integer
nanosecond min, max and sum and operation counts, from which the mean
is sum divided by count. Latency percentiles use nearest ranks over the
driver histogram, and report the selected bucket's inclusive upper
endpoint. They include eligible late completions. Inexact buckets can
round a percentile upwards, even above the exact maximum. Empty GET or
SET latency classes produce unavailable results, with explicit zero
observations. No per-request data are reconstructed.

Across independent runs or block effects the descriptive quantile at
probability p linearly interpolates at zero-based index
`(n - 1) * p`. IQR is Q3 minus Q1. MAD is the median absolute
deviation from the sample median, without normal-consistency scaling.
Configuration latency summaries describe the distribution of run-level
percentiles. For example, their median p99 has five inputs when the
operation class is present in every run. A pooled request p99 answers
a different question. No request pooling, favorable-result exclusions,
outlier deletion, significance testing or bootstrap intervals are used.
Five blocks provide limited precision. These are descriptive effects.

Shard speedup divides each throughput by the one-shard throughput in
the same block, distribution, mix, client count and active group
generation. The median is computed over the five paired ratios.
Concurrency speedup for uniform loads divides each throughput by the
same-shard one-client throughput at the same mix and block. Per-client
efficiency is that ratio divided by client count. The 64-client-only
primary hot-key cases support no concurrency scaling contrast.
A nonpositive control throughput cannot serve as a denominator.

### Frozen directional hypotheses

| Hypothesis | Effect per block | Expected |
| --- | --- | --- |
| H1 | Uniform 100/0 and 64 clients, 16-shard throughput divided by one-shard throughput | Greater than 1 |
| H2 | Uniform with 64 clients, difference between the 50/50 and 100/0 16-to-one shard ratios | Negative |
| H3 | At 64 clients, hot minus uniform 16-to-one shard ratio, separately for each of the three mixes | Negative |
| H4 | Uniform 100/0 and one client, 64-to-one shard ratio | Less than 1 |
| H5 | Uniform 100/0 and 64 clients, natural log of 64-to-16 throughput ratio minus natural log of 4-to-one ratio | Negative |

The five signed effects and their median, range and IQR are published.
All five in the expected direction give *directionally consistent*.
All five in the opposite direction give *directionally contrary*.
Any other result, including any exact tie, is *mixed or inconclusive*.
These labels have no significance threshold. H4 states a directional
hypothesis about overhead. The contrasts cannot identify causation or
prove a specific bottleneck. Different speedups under 50/50 and 100/0
offer no direct measurement of the global accounting lock.

### Output schema and figures

`exp002-analysis-v1` records implementation version and Python source
digests, frozen plan and campaign hashes, recorded executable identity,
eligibility and audit status. Validation produces `analysis-manifest.json`,
`validation-summary.json` and `exclusions.json`. Primary synthetic output
also includes:

| File | Row or document unit |
| --- | --- |
| `run-metrics.csv` | Active logical run in frozen order, with generation, seed, operation counts, rates and aggregate/GET/SET latency statistics |
| `client-counts.csv` | Active run and zero-based client ID; warm-up, measured cohort and late counts |
| `per-second.csv` | Active run and zero-based second; successful GET, SET and aggregate completion counts |
| `configuration-summary.csv` | Distribution, clients, mix and shards; five-run summaries with per-metric counts |
| `paired-shard-speedups.csv`, `shard-speedup-summary.csv` | Observed block ratios and five-block summaries |
| `concurrency-scaling.csv`, `concurrency-summary.csv` | Uniform block ratios, per-client efficiencies and five-block summaries |
| `hypotheses.json`, `hypotheses.csv` | One record per predefined contrast, with five block values, summary and directional counts |
| `figures/*.svg` | Six figures describing the distributions and matched comparisons |
| `SHA256SUMS` | Sorted relative file names and SHA-256 digests |

Source counters and integer latency summaries are integers. Derived
rates, means, proportions, summaries and effects use exact rational
arithmetic from the integer inputs, except the H5 logarithm, which
uses 60 decimal digits before aggregation. Derived decimals are written
with nine decimal places, rounded half-even. JSON uses sorted keys,
compact separators, ASCII escapes and a final LF. CSV uses UTF-8 and LF,
with empty fields for unavailable values. SVG uses UTF-8 and LF.
The same sealed source, implementation and options yield byte-identical
outputs in different destinations. Outputs omit generation timestamps
and destination paths. Recorded executable paths are historical inputs.

Uniform throughput is plotted against shards and clients. Paired shard
speedup has uniform panels and a separate uniform versus hot figure at
64 clients. Another figure shows uniform run-level p99 in milliseconds.
The dispersion figure plots each observed block throughput by workload
and shard count. Figures have positive log₂ spacing for shard/client
counts, equally spaced block positions, and independent y scales per
panel starting at zero. Cross-block dispersion uses median and IQR
whiskers, while the block plot displays individual runs. Whiskers
describe observations and supply no confidence intervals. All six
synthetic figures carry the watermark
`SYNTHETIC TEST DATA — NOT MEASURED PERFORMANCE`.

## Pilot diagnostic report and qualification

`analyze.py pilot` needs a complete sealed pilot campaign and a new
output directory. It publishes run, client and per-second tables and
`pilot-diagnostics.json`. The four P4/P5 matched four-versus-eight
worker comparisons report eight-minus-four throughput and latency.
Raw report and telemetry sizes, sampled RSS, available memory and output
disk extrema, warm-up counts, and observed thermal and throttle extrema
remain traceable to the raw artifacts. System sampling can miss peaks.
Only newly bound pilots record controls during execution and the
post-cleanup cooldown endpoint. The driver exposes warm-up totals and
complete measurement bins but no warm-up time series. Unavailable
observations stay explicit.

The [pilot decision rules](schema/qualification-v1.md#decision-rules)
and [prospective thermal correction](schema/qualification-v2.md) specify
the checks before measurement. Replay uses the sealed policy version.
These operational checks screen the feasibility of the proposed primary
plan. They do not evaluate the five research hypotheses. A pilot decision
can support a separate approval request. It cannot select workers,
revise durations, expand a budget or grant permission.

The first genuine pilot failed measurement-window stability, throttling
and cooldown recovery. It recorded 32 counter paths with no missing
expected paths or resets. V1 could hide an increase alongside missing
data, obscure its magnitude after a reset or silently cap discovery at
64 paths. The recorded evidence does not implicate these cases in the
historical failure. V2 requires explicit discovery status at baseline
and throughout sampling. Even complete scans cannot establish continuous
thermal stability between samples.
ENG-015 changes no thresholds or sampling conditions.
[ENG-016](schema/qualification-v3.md) screens preparation readiness using
25 scheduled readings over two minutes and a five-second launch budget.
The first accepted endpoint supplies the fixed thermal reference. The
guard and subsequent sessions cannot move it. These engineering choices
await independent review and a bounded non-workload rehearsal. Sampling
cannot establish thermal equilibrium or resolve the earlier failures.
The host remains unqualified.

## Threats to validity

- A closed-loop depth-one TCP client waits for a reply before issuing
  another operation. During stalls it issues fewer requests, producing
  coordinated omission relative to an independent arrival process. The
  reported latency describes issued operations under this closed-loop
  protocol.
- Client and server share the host and CPU resources. Heterogeneous
  cores, OS scheduling, dynamic clock frequencies and thermal throttling
  may affect both processes. Loopback omits real-network delay and
  transport contention. Shared-host throughput cannot establish server
  saturation or identify a physical-core efficiency.
- The fixed-size dataset and values, all-hit GETs, overwrite-only SETs
  and specific hot-key generator constrain external validity. Timed runs
  can consume different prefixes despite using matched deterministic
  streams. Randomized key routing can vary hotspot placement.
- Histogram quantization affects percentile resolution. Five repetitions
  limit inferential strength, particularly with time-varying host
  conditions. Sampled RSS can miss spikes.
- The workload-specific reply and end-state oracle constrains observed
  values. It establishes no general temporal linearizability proof.
  A separate concurrency suite checks bounded histories.
- The one-shard variant shares the current sharded code and accounting
  protocol. Historical single-lock comparisons require a separate
  design. Attribution to lock contention, parsing, networking or other
  components needs additional instrumentation. This single-host
  experiment cannot establish production capacity or general Redis
  compatibility.

## Verified research references

- Brian F. Cooper, Adam Silberstein, Erwin Tam, Raghu Ramakrishnan and
  Russell Sears. “Benchmarking Cloud Serving Systems with YCSB.”
  ACM SoCC 2010, pp. 143–154. The paper motivates workload families
  parameterized by operation mix and popularity. EXP-002 defines its own
  workload generator and validation oracle. [Primary paper copy](https://courses.cs.duke.edu/fall13/cps296.4/838-CloudPapers/ycsb.pdf#page=1),
  [DOI](https://doi.org/10.1145/1807128.1807152).
- Hyeontaek Lim, Dongsu Han, David G. Andersen and Michael Kaminsky.
  “MICA: A Holistic Approach to Fast In-Memory Key-Value Storage.”
  USENIX NSDI 2014, pp. 429–444. MICA illustrates how placement and
  end-to-end request processing can interact in an in-memory store.
  Its design and reported performance apply to its own implementation
  and test conditions. [USENIX proceedings and paper](https://www.usenix.org/conference/nsdi14/technical-sessions/presentation/lim).
- Maurice P. Herlihy and Jeannette M. Wing. “Linearizability: A
  Correctness Condition for Concurrent Objects.” ACM TOPLAS 12(3),
  1990, pp. 463–492. The real-time ordering condition distinguishes
  temporal correctness from checking returned values and a final state.
  [Author-hosted paper](https://www.cs.columbia.edu/~wing/publications/HerlihyWing90.pdf#page=1),
  [DOI](https://doi.org/10.1145/78969.78972).
- Redis documentation, “Redis benchmark.” Its connection, keyspace and
  pipeline guidance motivates controlling client and transport settings
  when comparing rates. [Redis documentation](https://redis.io/docs/latest/operate/oss_and_stack/management/optimization/benchmarks/).
- Tokio documentation, “Module runtime” and “Struct Mutex.” Runtime
  scheduling and synchronization are part of the execution conditions.
  Recording worker counts and holding synchronization choices fixed
  makes these conditions explicit. [Tokio 1.54.1 runtime](https://docs.rs/tokio/1.54.1/tokio/runtime/),
  [Tokio Mutex](https://docs.rs/tokio/latest/tokio/sync/struct.Mutex.html).
- Gil Tene, `wrk2`, “A note about wrk2’s latency measurement technique.”
  The discussion explains the difference between request completion
  latency under closed-loop load and latency relative to independently
  planned arrivals. [wrk2 README](https://github.com/giltene/wrk2#a-note-about-wrk2s-latency-measurement-technique).
- Nicholas Nethercote and contributors, *The Rust Performance Book*,
  “Benchmarking.” Its guidance motivates
  representative workloads and attention to run-to-run variability.
  [Benchmarking chapter](https://nnethercote.github.io/perf-book/benchmarking.html).
