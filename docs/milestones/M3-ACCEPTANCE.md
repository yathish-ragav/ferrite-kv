# M3 Expiration Engineering Verification

## Disposition

**M3 is functionally accepted.** M3E passed independent engineering
review and GitHub Actions at revision
`7a0fafbaf546cdca7d5f881565f1068166f464aa`,
identified by the `m3-functional-baseline` tag.
This acceptance does not establish production readiness or experimental
host qualification. M3A–M3D
have been independently accepted, including green M3D CI. The verification
found a gap in executable reclamation coverage and added one integration
regression. No concrete defect in the accepted production implementation
was found during this review.

## Repository and accepted revisions

The branch is `m3/concurrency-ttl`. At entry, HEAD and the local
`origin/m3/concurrency-ttl` tracking ref were both
`faa708b2100ea69f0b9a97f241f3841dd48aeb32`, and the working tree and index
were clean. The M2 tag `m2-functional-baseline` resolves to
`0e6d5e2806be757d7288cc1ae6f7df31086f86d7`, as recorded in
[M2 acceptance](M2-ACCEPTANCE.md). The comparison of branch refs is local.

| Increment | Accepted revision | Scope |
| --- | --- | --- |
| M3A | `b1d624d21d4143ff22c0aa26aa4b4886c57edd5a` | Expiration architecture and concurrency contract |
| M3B | `459f2257e522bf71bc31f08f1687a13eb69db616` | Storage expiration and exact live accounting |
| M3C | `2500679da20ac236dc85f15e12596d29e6a67af9` | RESP2 commands and TCP integration |
| M3D | `faa708b2100ea69f0b9a97f241f3841dd48aeb32` | Bounded maintenance and executable lifecycle |

M3E adds verification and documentation on top of M3D in the working tree.
Production Rust source, public interfaces, crate dependencies and lockfile
match accepted HEAD. The historical experiments and evidence remain frozen.

## Implemented guarantees and integrated review

The [expiration contract](../EXPIRATION.md) governs M3. The storage and
command boundaries in [architecture](../ARCHITECTURE.md),
[protocol](../PROTOCOL.md) and [security](../SECURITY.md) remain applicable.
The following table maps the accepted regression matrix onto the integrated
review and executed default test suite.

| Area | Implementation and verification |
| --- | --- |
| Syntax and arithmetic | Typed EXPIRE and TTL retain binary keys, validate arity before integer grammar and check signed conversion and positive deadline arithmetic before lookup. Tests in `command/tests.rs`, `command/executor/tests.rs` and `storage/tests/expiration/commands.rs` exercise signed extrema, static errors, reply sizing and pipeline continuation. Nonpositive seconds bypass multiplication. |
| Visibility and renewal | Each volatile resident carries an absolute nonnegative Unix millisecond deadline. Equality is live and TTL rounds half up. GET, EXISTS, DEL, TTL and DBSIZE use logical liveness. EXPIRE returns zero for missing or expired keys and reclaims expired residents on a validated assignment attempt. Renewals replace the deadline in place, including shortening. Tests in `storage/tests/expiration.rs` and `expiration/commands.rs` exercise exact boundary times, renewal, empty and binary keys, and immediate removal. |
| Resident accounting and SET | Entry and key/value payload totals include expired residents until physical removal or replacement. The volatile total corresponds to the linked residents with deadlines. Both SET admission checks retain the key shard, with preparation outside the accounting lock. Success clears any deadline, rejection preserves old value, charge and links. `expiration.rs` and `adversarial/expiration.rs` independently reconcile totals, placement and reciprocal links after controlled edits, admission races and simulated preparation failure. |
| Atomicity and time decisions | Canonical distinct-shard acquisition order and accounting last preserve batch atomicity. DBSIZE uses accounting alone while V=0, otherwise locks all shards and traverses volatile links at one sampled time. EXISTS and DEL reuse a single lazy effective-time observation after their final required lock. `adversarial/expiration.rs` covers first/last volatile transitions, cross-shard batches, fixed-order conflicting commands, and deadline crossings during shard/accounting waits, including shard 63. M2 sequential history checks remain intact. Expiration evidence uses explicit controlled schedules and expected states, without a general-purpose timed-history checker. |
| Clock policy | A per-store atomic maximum of valid wall-clock observations prevents observed expiry from reversing. Failed samples use the floor for existing deadlines, reject new positive assignments and skip the affected maintenance visit. Tests cover rollback between shards, forward leaps, clock conversion, unavailable samples and later recovery. |
| Bounded maintenance | One driver rotates through at most eight shards per cycle with nonblocking shard and accounting attempts, one clock sample per successful volatile visit and at most four candidates per shard. It reclaims through the common charged removal path. `expiration/maintenance.rs` covers all shard counts, full budgets, sparse maps, ring repairs, foreground edits, contention, failed clocks and capacity release. Structural bounds hold even when the backlog is large. |
| TCP and cancellation | Ordered request/response processing retains M2 framing and backpressure. Dropping a queued future releases locks and leaves logical state intact. Applied mutations survive loss of reply. `adversarial/tcp.rs`, `expiration/commands.rs`, `tests/tcp_connection.rs` and `maintenance_tests.rs` cover fragmentation, pipeline order, reconnection, committed prefixes, queued cancellation, watch closure, stop priority and listener drain. |
| Executable integration | `run_server` constructs one shared store and polls `maintain` alongside the listener and signal in `supervise`. The new `executable_maintenance_releases_resident_payload_capacity` test verifies the actual executable path over loopback TCP. |

The executable regression fills the default 64 MiB logical payload ceiling
with 64 permanent pairs and proves an additional unrelated SET is rejected.
It then assigns one second of expiration to a resident and polls admission of
the unrelated key from a second connection. No command removes or replaces
the expiring resident before successful admission. Logical absence alone
cannot release the charge. The test observes successful admission, expired
and permanent TTL states, the new empty value, exact live size, and clean
SIGTERM shutdown on Unix. The 15-second observation deadline bounds the test.
It is a real-clock smoke test with no exact maintenance timing guarantee.
Deterministic tests retain responsibility for structural work and exact time
boundaries.

## Local verification

Rust and Cargo 1.100.1, Python 3.10.12 and Linux 6.8.0-149-generic x86-64
(glibc 2.35) were used. Commands completed with the results below.

| Command | Result |
| --- | --- |
| `cargo fmt --all` | Passed |
| `cargo fmt --all --check` | Passed |
| `cargo check --locked --offline --all-targets` | Passed |
| `cargo test --locked --offline` | Passed, 216 tests |
| `cargo test --locked --offline --example exp002` | Passed, 23 tests |
| `cargo clippy --locked --offline --all-targets -- -D warnings` | Passed |
| `cargo build --locked --offline --release` | Passed |
| `python3 -B -m unittest discover -s tests/differential -v` | Passed, 17 tests |
| `python3 -OB -m unittest discover -s tests/differential -v` | Passed, same 17 tests |
| `git diff --check` | Passed |

The default suite ran with authorized loopback access. Six example tests and
socketpair-based Python tests initially failed due to sandbox restrictions.
Their authorized reruns passed. Clippy initially identified a byte-array
comparison in the new executable test. The comparison was corrected, format,
check and Clippy passed, and the scoped runtime test passed again with socket
permissions. The release build was unaffected by the test-only correction.

### Unique test inventory

`cargo test --locked --offline -- --list` succeeded at accepted HEAD and
after the addition. Both inventories contain distinct names. Their set
comparison has zero removals and one addition.

| Suite | Accepted M3D | M3E |
| --- | ---: | ---: |
| Library unit tests | 165 | 165 |
| Executable unit tests | 7 | 7 |
| Runtime integration tests | 16 | 17 |
| TCP integration tests | 27 | 27 |
| Doc tests | 0 | 0 |
| **Default Rust suite** | **215** | **216** |
| EXP-002 example tests (separate) | 23 | 23 |
| Python differential self-tests (separate) | 14 | 17 |

The 216 default tests, 23 example tests and 17 Python harness tests account
for 256 unique tests in the requested suites. The optimized Python execution
and the scoped Rust retest repeat existing names. Three new Python self-tests
cover per-process rounding intervals and reply type rejection, inconclusive
brackets and refusal to launch a different Redis version. The historical
EXP-002 Python suite was outside the requested verification.

## Redis differential correctness

The same release build ran three complete unchanged M2 campaigns and one
separately isolated M3 expiration campaign per the
[differential procedure](../../tests/differential/README.md). The parent
inherited an invalid shard selector to exercise the harness's removal of
that override. Redis's actual `--version` output was
`Redis server v=6.0.16 sha=00000000:0 malloc=jemalloc-5.2.1 bits=64 build=d6ed09173b889769`.
The invocation used the extracted Ubuntu `redis-server` symlink. Both
package hashes matched the historical recorded reference.

| Campaign | A exact | B arity | C intentional | T bracketed | D discrepancies | E environment | Total | Children reaped |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| M2 run 1 | 3164 | 10 | 2 | 0 | 0 | 0 | 3176 | 8 |
| M2 run 2 | 3164 | 10 | 2 | 0 | 0 | 0 | 3176 | 8 |
| M2 run 3 | 3164 | 10 | 2 | 0 | 0 | 0 | 3176 | 8 |
| M3 expiration | 50 | 5 | 0 | 7 | 0 | 0 | 62 | 2 |

All campaigns and both M2 report equality checks exited zero. The three M2
reports were byte-identical and their generated request digests and final
DBSIZE (18, 10, 7) matched the original Task #016 results. These repeated
campaigns exercise the same cases. The M3 report preserves all 62 paired
request/reply observations. Positive assignment durations of 90–240 seconds
were bracketed independently from each server's assignment send through its
TTL reply. Each observed integer fell within its calculated interval. The
intervals account for elapsed time rounded up, millisecond quantization and
nearest-second TTL rounding. Exact tick agreement was unnecessary.

### Evidence identity

Fresh persistent directory:
`~/Developer/ferrite-evidence/m3e-correctness.aIvHJ6/`.
It contains the actual campaign commands, source and binary provenance,
accepted and final default-suite inventories, copies of the runners and
runtime test, raw JSON results, interpretation limitations and SHA-256
manifest. All manifest entries passed `sha256sum -c SHA256SUMS`.

| Artifact | SHA-256 |
| --- | --- |
| `target/release/ferrite-kv` | `7c391b72c98891be17ee38c01528714f9f55ff0c99563baee79384c9d6bc8905` |
| Redis executable (symlink target) | `863e4221e24830415c0e1d052a254e0bdb57a61425d9dcbd5f1b71997dfecd1a` |
| `m2-run-1.json`, `m2-run-2.json`, `m2-run-3.json` (each) | `331e5544970c16fcecc352d105337b1e49ca1be83170188ecb295db543cc05ce` |
| `expiration.json` | `86deab013344eda5f7227e8b395a80d07cb1c2e820c2adf14945eae27341bf5a` |
| `SHA256SUMS` | `6a8adf2a0979dfc51d55aaabfa1a8c78f67bc5a489c7504f0cd5e546b9443baf` |

The reports identify accepted HEAD and the actual tested release executable.
The production sources matched HEAD, while M3E tests and documentation were
in progress. The separately recorded build and executable hash give local
provenance without cryptographic source-to-binary attestation. The M2 report
schema retains aggregate counts, workload and final-state digests and raw
failure details. The M3 report adds per-case raw reply frames and monotonic
brackets. Historical artifacts were left in place.

### Compatibility boundaries

- FerriteKV checks signed positive deadline multiplication and addition.
  Redis 6.0.16 historical signed arithmetic outside its valid range cannot
  establish a valid reference. Signed extremes and exact millisecond
  boundaries were exercised in deterministic FerriteKV tests only.
- FerriteKV DBSIZE takes an exact live snapshot. Redis can count resident
  expired keys awaiting reclamation. Differential size comparisons use
  controlled states with live far-future deadlines or explicit removal.
- FerriteKV uses static error wording and exact error classes for arity.
  The M2 intentional differences for SET NX and TYPE remain checked.
  SET options, conditional EXPIRE, PEXPIRE, PTTL, PERSIST and other unsupported
  commands remain outside the supported command subset.
- The process-local nondecreasing effective clock is a FerriteKV policy.
  Real-clock TTL comparisons assume a stable wall clock relative to monotonic
  time. Deterministic tests separately exercise clock failure and rollback.

## Remaining risks and obligations

- Logical expiration is independent of cleanup. Unreclaimed residents can
  conservatively deny unrelated SET admission. Persistent contention, clock
  failure, worker scheduling delays or shutdown can defer reclamation
  indefinitely. The clock floor can prolong real elapsed lifetimes during
  rollback and cannot persist across process restart.
- Exact live DBSIZE can lock every shard and traverse every volatile
  resident. Bounded maintenance limits structural work only. Hashing,
  collisions, deallocation, retained capacity and synchronous work can
  still affect latency, RSS and cooperative shutdown. No expiration
  throughput or latency measurements have been collected. Tests cover
  controlled schedules and finite observations. Allocator failures are
  not injected and unrestricted interleavings are unverified.
- Persistence, eviction, and authentication remain planned. Loopback clients
  can access the shared database without credentials. ENG-001/ADR-006 is the
  next persistence design obligation, including durable ordering, absolute
  deadlines, admission and failures, cancellation, and trustworthy recovery
  time. See [persistence](../PERSISTENCE.md#open-question-for-adr-006).
- EXP-002 remains an outstanding research obligation under the frozen M2
  acceptance record. Historical qualification remains FAIL, with the
  measurement-window, thermal-throttling and cooldown issues outstanding.
  This is separate from M3 functional engineering. Primary execution and
  public primary reporting remain disabled. No timed campaign or readiness
  rehearsal, experimental authorization or performance ranking is part of M3E.

M3 functional acceptance is complete. Further implementation requires
separate milestone authorization. EXP-002 research qualification remains
outstanding.
