# FerriteKV — Final-server performance characterization

## Status

EXP-003 descriptive measurement collection is complete.

The results characterize the implemented server on one controlled laptop
environment. They do not constitute formal benchmark qualification,
independent reproduction, production readiness or general superiority
over Redis.

## Experiment coverage

| Study | Completed trials |
| --- | ---: |
| Primary FerriteKV versus Redis comparison | 36 |
| Final-server shard scaling | 24 |
| TTL, DBSIZE, RSS and maintenance | 24 |
| Persistence and graceful recovery | 24 |
| Total | 108 |

Historical experiments, smoke tests and interrupted attempts are excluded
from this total.

## Environment

- Intel Core i5-13500H, 12 physical cores and 16 logical CPUs.
- Approximately 15 GiB usable RAM.
- Ubuntu 22.04 LTS, GNU/Linux, local ext4 storage.
- Server placement: logical CPUs 0–3.
- Driver placement: logical CPUs 4–7.
- Four Tokio worker threads for FerriteKV.
- Default configuration: 16 storage shards.
- Redis 7.4.2 Alpine container for the primary comparison.
- Native FerriteKV executable and Docker-published Redis loopback port.

CPU placement was controlled but not exclusive. Container networking,
runtime differences and unpinned supporting processes limit attribution
of the measured differences to the storage engines alone.

## Primary comparison

The primary descriptive study uses 10,000 keys, 16-byte keys,
256-byte values, five-second warmup and ten-second measurement
windows. Each configuration has three repetitions per engine.

Persistence is disabled for both engines.

| Workload | Clients | Pipeline | FerriteKV ops/s | Redis ops/s |
| --- | ---: | ---: | ---: | ---: |
| GET | 1 | 1 | 85,992.2 | 46,426.9 |
| SET | 1 | 1 | 83,916.3 | 45,713.0 |
| GET | 16 | 1 | 435,174.7 | 186,150.9 |
| SET | 16 | 1 | 224,177.3 | 186,634.3 |
| 95% GET / 5% SET | 16 | 1 | 428,282.7 | 190,106.2 |
| 95% GET / 5% SET | 16 | 16 | 605,689.6 | 1,227,307.2 |

Throughput values are medians across three repetitions.

The study recorded 112,114,878 measured operations.

One FerriteKV mixed-workload trial exceeded its within-window
variability criterion and remains included. An interrupted earlier
B06 attempt containing four trials remains separate from the totals.

FerriteKV achieved higher measured throughput in the five non-pipelined
configurations. Redis achieved substantially higher throughput in the
pipelined mixed configuration.

Concurrent SET also exhibited higher FerriteKV p99 latency than Redis.
These negative results are retained.

## Final-server shard scaling

Sixteen clients, pipeline depth one, four Tokio workers,
10,000 keys, 256-byte values and disabled persistence.

| Shards | GET ops/s | Mixed ops/s |
| ---: | ---: | ---: |
| 1 | 216,688.9 | 215,749.9 |
| 4 | 434,378.6 | 431,101.1 |
| 16 | 435,255.3 | 431,435.3 |
| 64 | 432,471.9 | 426,248.5 |

The 24 trials recorded 90,144,940 measured operations.

Throughput approximately doubled between one and four shards.
Further increases produced no substantial throughput improvement
under this workload and CPU placement.

One variable mixed-workload trial is retained.

The default remains 16 shards. These measurements do not establish
a universally optimal shard count and cannot qualify the frozen
M2 EXP-002 experiment.

## Expiration and concurrent workloads

Python-driven secondary experiments use separate workload definitions
and are not directly comparable with the primary Rust-client study.

| Workload | Median actions/s | Median p99 (us) |
| --- | ---: | ---: |
| No TTL, 16 clients | 28,395.0 | 1,597.072 |
| TTL, 16 clients | 27,755.8 | 1,682.440 |
| Persistent DBSIZE | 60,180.6 | 32.764 |
| Volatile DBSIZE | 2,043.8 | 605.481 |
| Concurrent persistent DBSIZE | 6,396.8 | 404.935 |
| Concurrent volatile DBSIZE | 2,046.4 | 698.123 |

The TTL workload achieved approximately 2.25% lower logical
throughput than its matched no-expiry control.

TTL writes use SET followed by EXPIRE. This is not atomic.
Logical actions and wire commands are counted separately.

DBSIZE with volatile residents requires a more expensive live
snapshot than the persistent-only accounting path.

The concurrent workloads achieved different background write rates.
The concurrent volatile cohort lacks a separate exhaustive TTL check.

## Memory and maintenance

| Metric | Observed median |
| --- | ---: |
| Empty process RSS | 3.75 MiB |
| Populated process RSS | 9.75 MiB |
| Paired incremental RSS | 5.875 MiB |
| Logical key/value payload | 2,720,000 bytes |
| Nominal internal resident charge | 5,280,000 bytes |

The populated dataset contains 10,000 keys.

RSS is sampled process residency, not a guaranteed peak or an
enforced process-memory ceiling.

All 384 targeted expirations were reclaimed during concurrent
writer activity across three maintenance trials.

The secondary campaign recorded 1,899,473 timed logical actions
and 1,003,258 background writes. These categories remain separate.

## Persistence

| Policy | Clients | Median writes/s | Median p99 (us) |
| --- | ---: | ---: | ---: |
| Disabled | 1 | 32,716.0 | 21.254 |
| Disabled | 16 | 28,793.4 | 1,540.079 |
| Never | 1 | 11,990.6 | 88.874 |
| Never | 16 | 20,011.0 | 843.830 |
| Everysec | 1 | 11,414.6 | 99.576 |
| Everysec | 16 | 19,393.0 | 826.299 |
| Always | 1 | 482.6 | 3,614.344 |
| Always | 16 | 483.0 | 85,570.370 |

All 24 trials passed, including 18 verified graceful recoveries.
The campaign recorded 1,878,430 timed writes and 199 late writes.

Both always configurations exceeded the 15% descriptive
repetition-spread threshold. Their results remain included.

Everysec retained approximately 97% of never throughput at
16 clients on this host.

These Python-client measurements include client overhead.
Graceful recovery does not demonstrate power-loss durability.

See [persistence characterization](PERSISTENCE-BENCHMARKS.md)
for detailed methodology, latency, variability and evidence hashes.

## Engineering conclusions

- Sharding improves concurrent read throughput under the tested conditions.
- Shared accounting and mutation coordination remain relevant write-path
  costs; their individual contributions have not been isolated.
- Exact volatile DBSIZE has a measurable cost.
- Synchronous persistence introduces substantial latency and variability.
- Approximate resident accounting must not be presented as RSS enforcement.
- The pipelined comparison identifies a meaningful performance limitation
  relative to Redis.

No additional production optimization is justified solely by these
descriptive measurements.

## Outstanding qualification obligations

- Single-client mixed primary workload remains unmeasured.
- Pure GET and pure SET at pipeline depth 16 remain unmeasured.
- EXP-001 remains historical and is not final-server evidence.
- EXP-002 remains historical FAIL with primary execution disabled.
- Formal EXP-003 qualification remains incomplete.
- Dedicated benchmark supervisor lifecycle fault coverage is incomplete.
- Independent reproduction of these measurements is not established.
- External deployment and hardware power-loss durability remain unqualified.

These are explicit limitations, not passed gates.

A functional portfolio release requires an explicit operator decision
accepting the deferred research obligations. It must not claim that
the original formal qualification criteria have been fulfilled.

## Evidence

Detailed acceptance history and archived evidence identities are
maintained in the [M8 plan](milestones/M8-PLAN.md) and
[persistence report](PERSISTENCE-BENCHMARKS.md).

The experiments use different revisions, clients and workload
definitions. Their operation counts must not be combined into a
single throughput measurement.

Raw host evidence is retained privately. Original failed attempts,
source archives and historical policies remain preserved.
