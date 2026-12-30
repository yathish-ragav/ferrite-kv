<div align="center">
  <img src="docs/assets/ferrite-mark.svg" alt="FerriteKV logo" width="96" />
  <h1>FerriteKV</h1>
  <p><strong>A concurrent, Redis-compatible key-value server written in Rust.</strong></p>
  <p>
    <a href="https://github.com/yathish-ragav/ferrite-kv/actions/workflows/ci.yml"><img src="https://github.com/yathish-ragav/ferrite-kv/actions/workflows/ci.yml/badge.svg?branch=main" alt="Main branch CI" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-2563eb" alt="MIT license" /></a>
    <img src="https://img.shields.io/badge/language-Rust-934521?logo=rust" alt="Rust" />
    <img src="https://img.shields.io/badge/runtime-Tokio-475569" alt="Tokio runtime" />
    <img src="https://img.shields.io/badge/protocol-RESP2-475569" alt="RESP2 protocol" />
  </p>
  <p><a href="#quick-start">Quickstart</a> · <a href="docs/INSTALL.md">Install</a> · <a href="#architecture">Architecture</a> · <a href="#performance-experiments">Benchmarks</a> · <a href="#engineering-documentation">Documentation</a> · <a href="https://github.com/yathish-ragav/ferrite-kv/releases">Releases</a></p>
</div>

## Overview

FerriteKV is a single-node database server built around explicit concurrency,
resource limits and failure contracts. Use standard RESP2 clients to explore
sharded storage, expiration, eviction and configurable append-only durability.

| 798 regression tests | 108 benchmark trials | 435K GET ops/s | 18/18 recoveries |
| ---: | ---: | ---: | ---: |
| Passed on the accepted test revision | Completed descriptive trials | Median, 16 clients, pipeline 1 | Verified graceful restarts |

The measured throughput is from one Linux laptop, with persistence disabled.
See the [performance report](docs/FINAL-PERFORMANCE.md) for exact workloads,
comparison limitations and negative results. Redis was faster in the measured
pipelined mixed workload; these experiments do not establish general superiority.

**Release status:** [v1.0.0 published](https://github.com/yathish-ragav/ferrite-kv/releases/tag/v1.0.0).
See the [changelog](CHANGELOG.md) and
[installation guide](docs/INSTALL.md).
Formal performance qualification remains deferred under the
[documented release exception](docs/milestones/M8-ACCEPTANCE.md).

This is an engineering portfolio project, not a production-ready Redis replacement.
The default server is loopback-only and in-memory; data is lost on exit unless
persistence is explicitly configured.

## Demonstration

<div align="center">
  <img src="docs/assets/demo.gif" alt="FerriteKV demonstrating Redis CLI compatibility, key expiration and persistent recovery" width="800" />
</div>

Recorded using the FerriteKV v1.0.0 release candidate and standard
Redis CLI. Demonstrates live command execution, automatic key
expiration and append-only recovery after a graceful restart.

## Highlights

- **Concurrent execution:** Tokio TCP networking, ordered pipelining and fixed-shard storage.
- **Bounded resources:** connection admission, protocol limits, logical memory accounting and optional sampled LRU eviction.
- **Data lifecycle:** per-key expiration, bounded reclamation and configurable append-only persistence.
- **Engineering evidence:** deterministic tests, real TCP regressions, documented failure contracts and reproducible benchmark tooling.

## Quick start

Requirements: Git, stable Rust and Cargo with Rust 2024 edition support, and
`redis-cli` for the examples. The documented experimental environment is Linux.

```sh
git clone https://github.com/yathish-ragav/ferrite-kv.git
cd ferrite-kv
cargo build --locked --release
./target/release/ferrite-kv
```

The server listens on `127.0.0.1:6379` by default. If that port is already
occupied, select another loopback port and use the matching port in the client.
Wait for the accept-loop startup log before connecting.

In a second terminal, try the following on a fresh FerriteKV instance:

```sh
redis-cli -h 127.0.0.1 -p 6379 PING                  # PONG
redis-cli -h 127.0.0.1 -p 6379 SET demo ferrite      # OK
redis-cli -h 127.0.0.1 -p 6379 GET demo              # "ferrite"
redis-cli -h 127.0.0.1 -p 6379 EXISTS demo demo      # 2
redis-cli -h 127.0.0.1 -p 6379 DBSIZE                # 1
redis-cli -h 127.0.0.1 -p 6379 TTL demo              # -1
redis-cli -h 127.0.0.1 -p 6379 EXPIRE demo 60        # 1
redis-cli -h 127.0.0.1 -p 6379 SET demo renewed      # OK; clears expiration
redis-cli -h 127.0.0.1 -p 6379 TTL demo              # -1
redis-cli -h 127.0.0.1 -p 6379 DEL demo              # 1
redis-cli -h 127.0.0.1 -p 6379 GET demo              # (nil)
```

Each invocation opens a new connection to the same shared store. Stop
the server with Ctrl+C (SIGINT), or SIGTERM on Unix. Shutdown is cooperative;
a response in progress can be truncated.

## Implemented capabilities

| Subsystem | Current implementation |
| --- | --- |
| Protocol | Bounded RESP2 arrays of bulk strings; binary-safe commands and values; fragmented and coalesced frames |
| Networking | Tokio multi-thread runtime, bounded connection admission, ordered pipelining, TCP backpressure and TCP_NODELAY |
| Commands | Nine typed commands with checked argument parsing and static error responses, plus connection-local AUTH, QUIT, INFO, COMMAND and CONFIG GET |
| Security | Loopback by default, opt-in private credential file, bounded login attempts and monotonic deadline, restricted authenticated external opt-in |
| Storage | Fixed 1–64 shards, immutable value snapshots and canonical multi-shard lock ordering |
| Admission | Atomic local/global resident entry and logical key/value byte accounting; rejected writes preserve prior state |
| Expiration | Absolute millisecond deadlines, logical expiry, renewal, exact live DBSIZE and bounded rotating reclamation |
| Persistence | Opt-in format-1 or format-2 append-only file, exclusive ownership, startup replay and an offline repair API on GNU/Linux ext4 |
| Lifecycle | Idle, frame assembly and write deadlines; supervised maintenance and graceful shutdown |
| Verification | Deterministic clock and concurrency tests, real TCP/process regressions, Redis 6.0.16 differential correctness |

### Supported commands

| Command | Behavior |
| --- | --- |
| `PING [message]` | PONG or the supplied binary-safe message |
| `ECHO message` | Returns the supplied message |
| `SET key value` | Insert or replace; success clears any existing expiration |
| `GET key` | Returns a live value or null if missing or expired |
| `DEL key [key ...]` | Removes targeted residents; counts distinct live removals |
| `EXISTS key [key ...]` | Counts live argument occurrences, including duplicates |
| `DBSIZE` | Exact live entry count |
| `EXPIRE key seconds` | Assign or renew a deadline; nonpositive duration deletes a live key |
| `TTL key` | Rounded remaining seconds, -1 for permanent, -2 for missing or expired |
| `AUTH password` | Authenticate this connection with the configured credential; required mode only |
| `QUIT` | Reply OK and close this connection |
| `INFO [server\|persistence]` | Fixed server and AOF configuration sections |
| `INFO reliability` | Fixed aggregate runtime diagnostics, schema version 1 (M7F, independently verified) |
| `CONFIG GET save\|appendonly` | Fixed configuration value as a two-bulk array |
| `COMMAND` | Array of the 14 supported command descriptors |

Command names ignore ASCII case; keys are case-sensitive. Empty keys and values
are valid. TTL rounds to the nearest second with ties up; equality with an
existing deadline is live. Wrong arity, unsupported commands, invalid integers
and rejected mutations return controlled errors. Invalid RESP framing closes
the connection.

`SET` options, conditional `EXPIRE`, `PEXPIRE`, `PTTL` and `PERSIST` are
unsupported. Metadata commands require authorization and accept only the
listed forms. AUTH accepts password-only RESP2, and failed repeat AUTH closes the
connection. See the [security contract](docs/SECURITY.md#auth-and-quit) and
[protocol contract](docs/PROTOCOL.md) for exact syntax, error semantics and
compatibility boundaries.

## Architecture

```mermaid
flowchart TD
    C[RESP2 clients] --> L[Tokio TCP listener]
    L --> H[Bounded connection handlers]
    H --> D[RESP2 decoder]
    D --> G[Connection authorization gate]
    G -->|Authorized ordinary command| X[Typed command parser and executor]
    G -->|Connection and metadata reply| E[RESP2 response encoder]
    X --> S[Shared Store]
    S --> S1[Shard 0]
    S --> S2[Shard 1]
    S --> SN[Shard N-1]
    S1 --> A[Global resident accounting]
    S2 --> A
    SN --> A
    M[Supervised expiration maintenance] --> S
    X --> E
    E --> H
    H --> C
```

The diagram shows the default in-memory path. Each connection executes
requests and writes replies in order. Separate connections may interleave.
The store uses randomized key routing, per-shard
Tokio mutexes and a separate accounting mutex. The locking order is ascending
distinct shard index, then accounting. Mutations publish map, expiration and
accounting changes under the required guards, with no suspension during
application. Guards are released before response encoding and network I/O.

Each successful SET is checked against both resident entry and payload limits.
In persistent mode one blocking owner serializes all store commands through
a bounded FIFO. It retains exclusive use of the prepared storage transition
across append, applies it and meets the selected policy before replying.

Expiration is independent of physical reclamation. Expired residents remain
charged until removal or replacement. The maintenance driver rotates through
at most eight shards and 32 volatile candidates per cycle, sleeping 10 ms
after each completed cycle. This bounds structural work, not wall-clock
latency; contention, scheduling and clock failures can delay reclamation.
DBSIZE uses a fast accounting-only path with no volatile residents, otherwise
it takes an all-shard live snapshot.

See the [architecture guide](docs/ARCHITECTURE.md),
[expiration contract](docs/EXPIRATION.md) and
[accepted architecture decisions](docs/adr/).

## Configuration and resource limits

Example startup with four shards and a non-default port:

```sh
FERRITE_BIND_ADDR=127.0.0.1:6380 \
FERRITE_SHARD_COUNT=4 \
RUST_LOG=info \
./target/release/ferrite-kv
```

| Environment variable | Default | Supported use |
| --- | --- | --- |
| `FERRITE_BIND_ADDR` | `127.0.0.1:6379` | Numeric IPv4 or IPv6 socket address; loopback permits port 0, external addresses require a fixed port and the exposure policy |
| `FERRITE_SHARD_COUNT` | `16` | Canonical decimal integer from 1 to 64; fixed at startup |
| `FERRITE_AOF_MODE` | Unset | `initialize` or `reopen` |
| `FERRITE_AOF_DIR` | Unset | Existing private directory with an absolute path |
| `FERRITE_AOF_POLICY` | Unset | `always`, `everysec` or `never` |
| `FERRITE_AOF_FORMAT` | `1` with AOF configured | Explicit `1` or `2` for initialize and reopen |
| `FERRITE_MAX_MEMORY_BYTES` | Unset | Canonical decimal byte ceiling from 256 through usize::MAX |
| `FERRITE_EVICTION_POLICY` | `noeviction` | `noeviction` or `sampled-lru` with an explicit ceiling |
| `FERRITE_PASSWORD_FILE` | Unset | Required-auth mode using a validated private file on GNU/Linux |
| `FERRITE_PASSWORD` | Unset | Any presence is rejected |
| `FERRITE_ALLOW_EXTERNAL` | Unset | Exactly `1` for an eligible assigned private IPv4 or unscoped IPv6 ULA address with required authentication |
| `RUST_LOG` | `info` (fallback) | Controls tracing log filtering |

With `FERRITE_PASSWORD_FILE` absent, loopback clients have unrestricted
access. Set it to an absolute path in a service-owned private 0700 directory,
separate from persistence and repair files. The file must be a service-owned
single-link regular 0600 file containing exactly 64 lowercase hex characters
generated from 32 random bytes, without a newline. Invalid security settings
exit before persistent initialization, recovery or binding. A new connection
must AUTH within 15 seconds, with at most three failed AUTH attempts or eight
denied frames. Restart to rotate credentials. Follow the
[credential provisioning requirements](docs/SECURITY.md#startup-and-credential-ownership).
For restricted external binding on GNU/Linux, set `FERRITE_ALLOW_EXTERNAL=1`,
a valid `FERRITE_PASSWORD_FILE`, and an explicit assigned unicast address in
`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16` or `fc00::/7` with a nonzero
port. Leave the exposure switch absent on loopback. The server rejects
wildcards, scoped external IPv6, mapped addresses, broadcasts, broadcast-subnet
identifiers and ambiguous assignments. Interface checks take snapshots before owner startup, after bind
and before accepting. Read the [binding policy](docs/SECURITY.md#binding-policy)
before enabling the switch. External deployment has not been qualified.

TCP carries reusable credentials and data in plaintext. Configure trusted
routing, source-restricted firewalls and rate limits before startup, prevent
untrusted forwarding and isolate both ends of trusted encrypted tunnels.
Private numbering and per-socket login limits cannot establish isolation or
prevent reconnect and distributed guessing.

Leave all three AOF variables unset for in-memory operation. To enable
persistence, set all three on [supported GNU/Linux ext4 storage](docs/PERSISTENCE.md#supported-environment).
Use `initialize` once with an empty, service-owned 0700 directory, then
`reopen` on subsequent starts. Partial configuration and recovery errors
prevent bind. Review the [durability policies](docs/PERSISTENCE.md#durability-policies)
before choosing a mode. Persistent sampled LRU requires explicit format 2.
Format 2 must be selected again on reopen, even when eviction is disabled.
Reopening with a different shard count is supported. Lowered ceilings can
reject historical transitions even when the final live dataset would fit.
Recovery applies recorded victims and never evicts to make a database fit.
Use a new empty directory to initialize format 2, preserving any format-1
database. Automatic migration is outside v1 scope.

With `always`, mutation success follows application, full AOF synchronization
and publication of the covered prefix. With `everysec` and `never`, success
can precede that barrier. The former schedules synchronization one second
after the first dirty append and drains on healthy shutdown. Delays can
extend the loss window. The latter relies on OS writeback for new records.
All modes synchronize recovery and clock-floor advances, even on reads.

Monitor free space as the AOF grows. After an uncertain exit, keep the
matching AOF, metadata and lock file together and use `reopen`. Replay can apply a complete
record even if the client received no reply. If recovery refuses a tail, stop and
follow the [offline review procedure](docs/PERSISTENCE.md#offline-repair-procedure).
Never truncate a corrupt complete record or reinitialize to bypass an error.

Invalid bind addresses or shard counts fail startup; there is no live
resharding or public hash-seed override. The startup log reports the actual
address and effective shard count.

| Default limit | Value |
| --- | ---: |
| Active TCP connections | 256 |
| Resident entries | 100,000 |
| Resident key/value payload | 64 MiB |
| Arguments per request | 64 |
| Individual bulk payload | 1 MiB |
| Encoded request or response | 2 MiB |
| Request header length (including framing) | 32 bytes |
| Idle timeout | 300 s |
| Frame assembly / response write timeout | 15 s each |
| Shutdown grace period | 10 s |

The optional memory ceiling charges key and value bytes plus 256 bytes per
resident. Sampled LRU considers bounded candidates in the destination shard
and may reject SET when local victims cannot supply sufficient capacity.
Map capacity, retained immutable snapshots, concurrent preparation, allocator
overhead, TCP buffers and runtime overhead consume additional memory.
See the [memory contract](docs/MEMORY.md) for accounting and eviction bounds.

Embedders can configure `ServerConfig::storage_limits` and
`ServerConfig::storage_shards` with `Store::with_shard_count`;
`Store::new(limits)` uses 16 shards. The executable supports the optional approximate ceiling. Exact entry,
payload and network timeout limits retain their defaults.

## Testing and correctness evidence

Run the standard verification commands from the repository root:

```sh
cargo fmt --all --check
cargo check --locked --all-targets
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

The [CI workflow](.github/workflows/ci.yml) checks Rust formatting, compilation,
the default test suite, Clippy, release compilation and EXP-001 shell syntax.
Separate benchmark-driver and Python harness checks (Python 3.10+ and loopback
socket access) are run explicitly:

```sh
cargo test --locked --example exp002
cargo test --locked --example exp003
python3 -B -m unittest discover -s benches/experiments/exp-002-sharding/tests -v
python3 -OB -m unittest discover -s benches/experiments/exp-002-sharding/tests -v
python3 -B -m unittest discover -s benches/experiments/exp-003-final-server -v
python3 -OB -m unittest discover -s benches/experiments/exp-003-final-server -v
python3 -B -m unittest discover -s tests/differential -v
python3 -OB -m unittest discover -s tests/differential -v
```

GNU/Linux persistence tests require supported local ext4. Set
`FERRITE_TEST_EXT4_ROOT` to a suitable absolute directory if `/tmp` is
unsuitable. The [M4F verification record](docs/milestones/M4-ACCEPTANCE.md)
documents the 291 default Rust tests, additional suites, Redis comparisons
and distinctions between process kills, injected errors and modeled loss.

The accepted [M3 baseline](docs/milestones/M3-ACCEPTANCE.md) recorded:

| Suite | Unique tests passed |
| --- | ---: |
| Default Rust tests | 216 |
| EXP-002 Rust example tests | 23 |
| Python differential harness self-tests | 17 |
| **Total for M3E verification scope** | **256** |

The M2 milestone additionally recorded 201 EXP-002 Python tests; these were
not rerun during M3E. The counts above refer to their documented acceptance
revisions, not a new execution by this README update.

In isolated comparisons against Redis 6.0.16, M2 recorded 3,164 exact typed
matches, 10 arity-rule matches and two intentional compatibility differences
per campaign, with no discrepancies or environment failures. M3 added 62
successful expiration comparisons (50 exact, five arity, seven bracketed TTL
cases). The repeated M2 campaigns exercised identical cases, not additional
unique tests. Details and reproduction instructions are in
[tests/differential](tests/differential/README.md).

The suites exercise controlled concurrency histories, binary ownership,
admission races, exact TTL boundaries, cancellation, bounded maintenance
and real TCP behavior. Finite testing does not prove all possible
interleavings, liveness or allocator-failure behavior.

## Performance experiments

FerriteKV separates correctness tests from performance measurements.
Experimental revisions, workload conditions and limitations matter more
than headline throughput.

### EXP-001 — TCP_NODELAY and pipelined PING

Historical measurements on an Intel Core i5-13500H laptop, loopback TCP,
50 clients, 100,000 requests per run and three repetitions per configuration:

| Pipeline depth | Baseline median (req/s) | TCP_NODELAY median (req/s) |
| ---: | ---: | ---: |
| 1 | 164,473.69 | 159,489.64 |
| 4 | 4,854.14 | 383,586.19 |
| 16 | 19,451.47 | 754,045.12 |
| 32 | 38,930.82 | 992,316.81 |

The experiment supports a pipelined-loopback improvement under those
conditions, not a general throughput claim or a comparison against Redis.
It used historical server revisions and did not measure direct request
latency; the exact benchmark-client version was not recorded.
See the [experiment report and raw measurements](benches/experiments/exp-001-tcp-nodelay/README.md).

### EXP-002 — Fixed-shard scalability

The frozen study compares 1, 4, 16 and 64 shards using the same server
architecture, across client counts, GET/SET mixes and key distributions.
Its first genuine 14-run pilot failed qualification on measurement-window
stability, thermal throttling and cooldown recovery. Subsequent readiness
work improved evidence collection and admission checks, not the qualification
result. Host feasibility remains unresolved. The 300-run primary design is
frozen; primary execution and public primary reporting are disabled.

The frozen EXP-002 experiment establishes no shard-count ranking
or sustained workload feasibility. Separate final-server descriptive
results are reported below and do not qualify EXP-002.
See [EXP-002](benches/experiments/exp-002-sharding/README.md),
the [methodology](benches/experiments/exp-002-sharding/METHODOLOGY.md)
and the [deferred research obligations](docs/ROADMAP.md#exp-002-research-obligation).

### EXP-003 — Final-server characterization

The descriptive study contains 108 completed trials across primary
Redis comparisons, shard scaling, secondary workloads and persistence.

Selected primary throughput medians:

| Workload | Clients | Pipeline | FerriteKV ops/s | Redis ops/s |
| --- | ---: | ---: | ---: | ---: |
| GET | 16 | 1 | 435,175 | 186,151 |
| SET | 16 | 1 | 224,177 | 186,634 |
| Mixed 95/5 | 16 | 1 | 428,283 | 190,106 |
| Mixed 95/5 | 16 | 16 | 605,690 | 1,227,307 |

![Selected throughput medians for FerriteKV and Redis](docs/assets/throughput.svg)

Measurements use native FerriteKV and Docker-published Redis on one
Intel Core i5-13500H laptop. Persistence is disabled in this comparison.
The results are workload-specific and do not establish general
performance superiority.

All 18 persistent recovery trials passed exact dataset verification
after graceful restart. Synchronous persistence showed substantial
latency and variability.

See the [complete results and limitations](docs/FINAL-PERFORMANCE.md)
and [persistence characterization](docs/PERSISTENCE-BENCHMARKS.md).

Formal EXP-003 qualification remains incomplete.

## Security and limitations

- Local processes can access all keys without credentials in disabled mode.
  Restricted external binding requires authentication and explicit opt-in.
  Interface snapshots cannot guarantee ongoing assignment or network isolation.
  Keep the server off the public internet. TLS is outside v1 scope.
- AOF files contain plaintext data and grow without a fixed bound.
  Acknowledged changes can be lost under `everysec` and `never`.
  Even `always` depends on reliable device flushes.
- The clock floor is process-local in memory mode and synchronized to
  metadata in AOF mode. Clock rollback, clock failure, contention
  or scheduling delays can extend visibility or delay physical reclamation.
- The approximate resident ceiling (A = P + 256R) and bounded sampled LRU
  with destination-shard-only victims do not guarantee RSS. Persistent
  eviction requires format 2 and can reject an oversized composite effect.
- Controlled shutdown can lose a reply after a mutation has applied.
  No durability, exact reclamation latency or production SLO is guaranteed.

Read the [security policy and resource model](docs/SECURITY.md) before
embedding the library or changing network limits.

## Roadmap

| Milestone | Status |
| --- | --- |
| M0 — Specification and setup | Complete |
| M1 — RESP2 and TCP server | Functionally accepted |
| M2 — Commands and concurrent storage | [Functionally accepted](docs/milestones/M2-ACCEPTANCE.md); EXP-002 research deferred |
| M3 — Concurrency and expiration | [Functionally accepted](docs/milestones/M3-ACCEPTANCE.md) |
| M4 — Persistence and recovery | [Functionally accepted](docs/milestones/M4-ACCEPTANCE.md) |
| M5 — Security | [Functionally accepted](docs/milestones/M5-ACCEPTANCE.md) |
| M6 — Memory management | [Functionally accepted](docs/milestones/M6-ACCEPTANCE.md) |
| M7 — Reliability | [Functionally accepted on the verified revision](docs/milestones/M7-ACCEPTANCE.md); merged into main; residual historical observations documented |
| M8 — Performance | [Descriptive acceptance](docs/milestones/M8-ACCEPTANCE.md); formal qualification open |
| M9 — Documentation and release | v1.0.0 published; standalone release acceptance verified |

See [the engineering roadmap](docs/ROADMAP.md) for dependencies, open
obligations and v1 release gates. Functional acceptance of M2 and M3 is
not a release or a performance qualification.

Out of scope for v1: replication, Redis Cluster, distributed consensus,
transactions, Lua scripting, Streams, RESP3, TLS, AOF compaction and
full Redis compatibility.

## Repository layout

```text
ferrite-kv/
├── src/
│   ├── protocol/       RESP2 decoder, encoder and wire types
│   ├── server/         Listener and connection lifecycle
│   ├── command/        Typed command parsing and execution
│   ├── storage/        Shards, admission, expiration and maintenance
│   ├── persistence/    AOF codec, replay and Linux file owner
│   ├── config.rs       Validated runtime configuration
│   └── main.rs         Startup, signal handling and supervision
├── tests/              Runtime, TCP and differential verification
├── examples/           Experiment driver entry point
├── benches/            Reproducible experiment artifacts and tooling
├── docs/               Contracts, ADRs, roadmap and acceptance records
└── .github/workflows/  CI
```

### Engineering documentation

- [Architecture and concurrency](docs/ARCHITECTURE.md)
- [RESP2 and commands](docs/PROTOCOL.md)
- [Expiration and clock semantics](docs/EXPIRATION.md)
- [Persistence contract and implementation gates](docs/PERSISTENCE.md)
- [Security and resource limits](docs/SECURITY.md)
- [Benchmark methodology](docs/BENCHMARKS.md)
- [Architecture decisions](docs/adr/)
- [Engineering roadmap and release gates](docs/ROADMAP.md)
- [Repository engineering rules](AGENTS.md)

## License

FerriteKV is distributed under the [MIT License](LICENSE).
