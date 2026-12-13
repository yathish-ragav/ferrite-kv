# FerriteKV Benchmarks

## Objective

Measure FerriteKV performance reproducibly and compare it with Redis
under documented, comparable workloads.

## Recorded experiments

- [EXP-001 — Impact of TCP_NODELAY on RESP2 PING pipelining throughput](../benches/experiments/exp-001-tcp-nodelay/README.md)
  preserves the historical raw measurements, tested revisions, summary
  statistics, and reproduction script for the loopback `PING` workload.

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
