# EXP-001 — Impact of TCP_NODELAY on RESP2 PING pipelining throughput

Date: 2026-12-13

## Research question and hypothesis

How does server-side `TCP_NODELAY` affect aggregate RESP2 `PING` requests
per second at pipeline depths of 1, 4, 16 and 32? The hypothesis was that
Nagle's algorithm and delayed acknowledgements were interacting to hold
back small replies, reducing throughput when clients pipelined requests.

The independent variable was server-side `TCP_NODELAY`. The dependent
variable was aggregate `PING` requests per second.

| Variant | Git commit | Socket policy |
| --- | --- | --- |
| Baseline | `0b0bce44c067f85ef8d6be3c00db2913268901a9` | Server leaves `TCP_NODELAY` at its socket default |
| Treatment | `ac778367b39de1bffd2713708b0c04a7b055c16e` | Server enables `TCP_NODELAY` on each accepted socket |

The project owner supplied all 24 historical measurements in
[raw-results.csv](raw-results.csv). The treatment was benchmarked as a
local diff before it was committed. The treatment commit identifies the
reviewed source used for reproduction.

## Recorded environment and workload

| Setting | Recorded value |
| --- | --- |
| Kernel | Linux 6.8.0-149-generic |
| CPU | 13th Gen Intel Core i5-13500H |
| Logical CPUs | 16 |
| Threads per core | 2 |
| Physical memory (`free`) | 15 GiB total |
| Swap | Disabled |
| `redis-cli` version | 6.0.16 |
| `redis-benchmark` exact version | Not independently recorded |
| Transport and address | Loopback TCP, `127.0.0.1:6380` |
| Build profile | Release |
| Server logging | `RUST_LOG=info` |
| Workload | RESP2 `PING`, 50 concurrent clients, 100000 requests per run |
| Pipeline depths | 1, 4, 16, 32 |
| Repetitions | 3 per variant and depth |

## Reproduction

Run these commands from the repository root to build the two revisions
in detached worktrees with separate build directories.

```bash
git worktree add --detach ../ferrite-exp001-baseline 0b0bce44c067f85ef8d6be3c00db2913268901a9
git worktree add --detach ../ferrite-exp001-treatment ac778367b39de1bffd2713708b0c04a7b055c16e
cargo build --locked --release --manifest-path ../ferrite-exp001-baseline/Cargo.toml \
    --target-dir ../ferrite-exp001-baseline/target
cargo build --locked --release --manifest-path ../ferrite-exp001-treatment/Cargo.toml \
    --target-dir ../ferrite-exp001-treatment/target
```

Start the baseline server in one terminal from the repository root.
Wait for the accept-loop startup log.

```bash
FERRITE_BIND_ADDR=127.0.0.1:6380 RUST_LOG=info ../ferrite-exp001-baseline/target/release/ferrite-kv
```

Run the wrapper in a second terminal from the same repository root
with `redis-benchmark` on `PATH`.

```bash
bash benches/experiments/exp-001-tcp-nodelay/reproduce.sh baseline ../exp-001-baseline-rerun.csv
```

Stop the baseline server with Ctrl+C in its terminal. Start the
treatment server there, then run the treatment wrapper command in
the second terminal once the server is ready.

```bash
# Server terminal
FERRITE_BIND_ADDR=127.0.0.1:6380 RUST_LOG=info ../ferrite-exp001-treatment/target/release/ferrite-kv

# Benchmark terminal
bash benches/experiments/exp-001-tcp-nodelay/reproduce.sh treatment ../exp-001-treatment-rerun.csv
```

Stop the treatment server with Ctrl+C after the run. The wrapper labels
measurements using the supplied variant. The caller selects the matching
binary and may override the address with `BENCH_HOST` and `BENCH_PORT`.
The wrapper creates the requested CSV and a companion `OUTPUT.csv.log`
containing benchmark stdout and stderr for every attempted run. Both
paths must be new. A failed run stops the script with a nonzero status
and leaves earlier successful rows and the diagnostics available for
inspection. Use fresh output paths for another attempt.

### Original benchmark command

```bash
for pipeline in 1 4 16 32; do
    echo "===== Pipeline depth: $pipeline ====="
    for run in 1 2 3; do
        echo "Run: $run"
        redis-benchmark \
            -h 127.0.0.1 \
            -p 6380 \
            -n 100000 \
            -c 50 \
            -P "$pipeline" \
            -q PING
    done
done
```

## Results

The table uses the median, minimum and maximum of the three CSV
measurements in each configuration. Speedup is the treatment median
divided by the baseline median.

| Pipeline depth | Baseline median (req/s) | Baseline min–max (req/s) | Treatment median (req/s) | Treatment min–max (req/s) | Median speedup |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 164473.69 | 152905.20–164744.64 | 159489.64 | 158227.84–165562.92 | 0.97× |
| 4 | 4854.14 | 4854.00–4855.36 | 383586.19 | 364130.91–413504.12 | 79.02× |
| 16 | 19451.47 | 19449.26–19459.92 | 754045.12 | 738352.88–880280.69 | 38.77× |
| 32 | 38930.82 | 38898.91–38938.16 | 992316.81 | 920660.56–1182117.62 | 25.49× |

### Estimated pipeline cycle duration

```text
cycle_ms = 1000 * concurrent_clients * pipeline_depth / requests_per_second
```

This calculation estimates the time to complete one batch per client
from aggregate throughput, assuming that all clients sustain full
pipelines. It provides a batch-cycle approximation. The experiment
collected no direct request latency measurements.

| Pipeline depth | Baseline estimate (ms) | Treatment estimate (ms) |
| ---: | ---: | ---: |
| 1 | 0.304 | 0.313 |
| 4 | 41.202 | 0.521 |
| 16 | 41.128 | 1.061 |
| 32 | 41.099 | 1.612 |

### Interpretation and limitations

The recorded results strongly support the hypothesis that enabling
`TCP_NODELAY` removes a substantial pipelining bottleneck. Baseline
depths 4 through 32 cluster near an estimated 41 ms per cycle, and
treatment medians at those depths improve by roughly 25× to 79×.
At depth 1, the treatment median was about 3% lower and the observed
ranges overlap.

- The exact Nagle and delayed-ACK interaction remains a hypothesis.
  The experiment collected no packet captures.
- Three runs per configuration on one host provide descriptive
  statistics. Warm-up, variation in background load, and run-order
  effects were not independently characterized.
- The original runs emitted CONFIG-related initialization warnings
  because FerriteKV lacks `CONFIG GET`. The supplied record contains
  throughput values. The exact `redis-benchmark` version and original
  diagnostic transcripts were not supplied with it.
- The workload measures the loopback `PING` path. Its results apply
  to this workload and environment.
