# FerriteKV Benchmarks

## Objective

Measure FerriteKV performance reproducibly and compare it with Redis
under documented, comparable workloads.

## Recorded experiments

- [EXP-001 — Impact of TCP_NODELAY on RESP2 PING pipelining throughput](../benches/experiments/exp-001-tcp-nodelay/README.md)
  preserves the historical raw measurements, tested revisions, summary
  statistics, and reproduction script for the loopback `PING` workload.

## Planned EXP-002 — Storage synchronization

The accepted Task #010 commit `ee85e02` is the historical single-map
library storage reference. Future comparisons of shard counts
should use one and multiple shards in the same revision so routing,
coordination and any later TCP integration can be distinguished from
changes between revisions.

Hold the ownership policy, admission checks, limits and Tokio runtime
configuration constant. Record worker count, mutex type, key skew, key
and value sizes, insert versus overwrite mix, multi-key frequency and
rejection rate. Copying new keys and values under the lock, map growth,
global accounting and retained GET handles can affect contention and
memory use. Record any changes to those factors and the measurement
boundary. Direct `Store` calls, typed command execution (including response
construction), and future end-to-end TCP runs exercise different paths.
Record parsing and encoding separately when a library workload includes
either. No EXP-002 measurements exist yet.

## Planned workloads

- GET-heavy.
- SET-heavy.
- Mixed reads and writes.
- Single-client.
- Concurrent clients.
- Pipelined workloads.
- TTL workloads.
- Persistence disabled or configured durability modes.

## Measurements

Record:

- Throughput.
- Latency.
- Workload configuration.
- Client count.
- Pipeline depth.
- Dataset characteristics.
- Duration.
- CPU and memory observations where available.

## Environment

Every benchmark report must include:

- CPU and hardware.
- Operating system.
- Software versions.
- Git commit.
- Build mode.
- Server configuration.
- Dataset.
- Client configuration.
- Workload.
- Measurement duration.

## Integrity

No benchmark results may be fabricated or presented without
reproducible evidence.

Performance optimization must be guided by measurements.
