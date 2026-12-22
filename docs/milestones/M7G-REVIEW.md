# M7G integrated reliability engineering review

## Entry and scope

Entry branch `m7/reliability`, HEAD and local upstream
`6a6d7eeecd088cd555bc7399cfb8735de1b8b308`. The supplied accepted exact-head
[CI #76](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50899195270)
passed all 473 default Rust tests, zero failed and zero ignored. The local
entry listing exactly matches the accepted M7F inventory. The index and
tracked tree were clean. All five annotated M2–M6 functional tag objects
and peeled ancestor commits match the historical identities in
[RELIABILITY.md](../RELIABILITY.md#status-and-baseline). ADR-006, ADR-008,
ENG-001 closure, EXP-002 historical FAIL and the research/host qualification
requirements retain their accepted dispositions.

This increment implements the missing deterministic R17 common scenario
and targeted invalid-startup/reopen cases. The [R2–R17 evidence matrix](m7g/evidence-matrix.md)
reconciles the applicable accepted and new evidence. M7C coverage-guided
verification remains a separate outstanding acceptance requirement. All
pre-existing untracked M7C graph/manifest/proposal files and `fuzz/` are
preserved, with their initial checksums verified after implementation.

## Implementation and design decisions

- The three common-scenario tests in
  `src/persistence/runtime/tests/integrated.rs` use real IPv4 loopback,
  one shard, a frozen scripted clock and small fixed synthetic binary
  inputs. Six shared-memory, twelve format-1 and eighteen format-2
  configurations cover the complete required valid tuple table. The
  [explicit configuration ledger](m7g/configuration-coverage.tsv) records
  individual final-run results and applicable sequence/accounting oracles.
  Exact reply-byte pipelines, live deadline equality, post-deadline
  visibility, payload/entry/approximate ceilings, exact live and expired
  pressure victims, duplicate batch keys, pre-login denial and terminal
  malformed suffix are verified. A second connection proves continued
  usability. All accepted test names and assertions remain present.
- Shared-memory fixtures reuse the existing clock constructor, sampler
  script and independent resident/ring/accounting reconciliation. Persistent
  fixtures use the actual policy-aware listener, supervised owner and FIFO,
  private ext4 paths, existing readiness tracing and checked shutdown.
  The owner clock and scheduled-work clock are controlled so no maintenance
  or due barrier races with the transcript. The normal scheduled maintenance
  and everysec due-boundary tests remain in the accepted suite. One
  test-only close observer snapshots the owner before descriptor disposal,
  using the existing independent exclusive-state oracle, and reports the
  consumed sampler script. This observation compiles only for tests.
- The literal effect sequence, M7D bitwise CRC-32C record constructor and
  independent metadata byte construction compare the entire AOF and marker.
  Checked close validates always, everysec dirty drain and never policy
  differences. Each of the thirty persistent cases reopens twice at
  controlled equality and post-deadline times (60 reopens). Recovery
  compares physical state, TTL links, index, accounting and exact journal
  and metadata bytes. The common tuple's one-shard pressure scenario is
  supplemented by the accepted 3/16/64-shard contention/routing and all-64
  budget coverage, as enumerated in the evidence matrix.
- Metrics compare transcript events and independent physical accounting
  after the handler and owner complete, with exact FIFO, append/apply,
  marker, barrier and reopened gauges. No new endpoint, metric schema or
  production collection behavior is introduced. Real executable tests in
  `tests/server_runtime/authentication.rs` exercise twenty invalid initial
  configurations plus twelve persistent pair cases, each with two rejected
  reopen configurations and one correct checked reopen. Both formats, all
  policies and auth modes are covered where applicable. No invalid child
  reaches a listener. The seeded pair's file names, inode/device and bytes
  (including the stale temporary metadata) remain identical across rejection.
- The fixture controls are private to their owning test or fresh owner
  thread; the close observation is consumed once. Existing deadlines and
  the standard concurrent Rust harness are retained. Fixture cleanup is
  checked, with unexpected persistent assertion failures retaining their
  synthetic pair for review. Existing fault and genuine
  process-crash coverage is reused within its accepted scope. The accepted
  Redis 6.0.16 ordinary correctness and client fixtures are unchanged and
  their actual historical configurations, version, digests and counts are
  reconciled in the evidence matrix.

## Tests and verification

| Default test target | Entry inventory | Candidate inventory | Added |
| --- | ---: | ---: | ---: |
| Library | 393 | 396 | 3 |
| Executable | 12 | 12 | 0 |
| Server runtime | 40 | 42 | 2 |
| TCP integration | 28 | 28 | 0 |
| Total | 473 | 478 | 5 |

The [exact previous listing](m7g/previous-test-inventory.tsv) and
[exact candidate listing](m7g/test-inventory.tsv) were generated from
actual `cargo test --locked -- --list` output, checked for duplicates,
and compared with the accepted M7F inventory. All 473 names are retained.
There are five additions, zero omissions and zero duplicate names.
Existing Rust assertions are untouched. The full candidate test count
is an inventory count pending ordinary-parallel execution in independent CI.

Verification used GNU/Linux x86_64 kernel `6.8.0-149-generic`, Rust
`1.100.1 (20ddd0171 2026-11-25)`, Cargo `1.100.1 (3acc79c0c 2026-11-05)`.
Focused tests used trusted supported-host `/tmp` ext4, unique mode-0700
fixture roots and real loopback. The normal Rust harness ran the five new
regressions with its default concurrency. All final fixture roots were
empty after successful runs and were removed. The local 180-second enclosing
command budget retains the existing five-second phase/transcript waits.

| Command | Final actual outcome |
| --- | --- |
| `cargo fmt --all` | PASS |
| `cargo fmt --all --check` | PASS |
| `cargo check --locked --all-targets` | PASS |
| `cargo test --locked m7g_ -- --nocapture` | PASS, five tests, zero failed/ignored, 36 valid common tuples, 20 rejected initialize cases, 24 rejected reopen cases, 60 common checked reopens |
| `cargo test --locked -- --list` | PASS, 478 names, 473 retained |
| `cargo clippy --locked --all-targets -- -D warnings` | PASS |
| `git diff --check` | PASS |
| `cargo test --locked` (full ordinary-parallel suite) | Deferred to independent GitHub Actions per entry authorization |
| `cargo build --locked --release` | Deferred to independent GitHub Actions per entry authorization |

No broad crash campaign, M7B investigation, comparative build, timed workload,
performance benchmark or release engineering ran locally.

### First failures and correction

The first locked compilation failed due to a missing `Durability` import in
the new test module. The import was added. The first supported-host focused
run failed all three then-current common-scenario tests at metric assertions.
The shared required-auth oracle counted only pre-login denied ordinary and
metadata requests, omitting failed AUTH from the denial counter. The
persistent oracle counted ordinary PING and ECHO as FIFO turns despite the
accepted local path. RELIABILITY.md explicitly defines both boundaries.
The corrected expected events count failed AUTH as both a denial and
an auth failure, and subtract two PINGs and one ECHO from the FIFO count.
The first real run's reply transcript had passed before these oracle
failures. No deadline, accepted assertion or production behavior changed.
The failed run and compiler log are retained in the private package.

The expanded five-test focused run passed. The final run tightened zero-event,
recovered-accounting and cleanup assertions and passed all five again. The
private package also preserves the preliminary untracked checksum comparison
that inadvertently included the newly created M7G previous-inventory file;
restricting that comparison to the entry M7C tooling paths verified every
pre-existing untracked checksum. No production defect was demonstrated.

## Remaining verification and risks

R17 is ready for independent engineering review. The new code uses real
TCP/storage/owner paths under controlled clocks, with direct FileOwner
reopens for the 60 controlled recovery observations. The retained accepted
subprocess crash, startup, shutdown and routing tests supply complementary
evidence. Candidate-wide acceptance and host qualification remain pending.
The full ordinary-parallel candidate suite, locked release compilation,
revision-specific green CI and independent disposition remain required.
Accepted Redis comparison and client correctness reports are retained with
historical revision provenance. The resource-aware authorization confines
local execution to focused new Rust regressions, so no new release-based
Redis comparison is claimed here.

M6F Busy and WouldBlock, the M7B readiness schedules and M7E's local recovery
readiness observations remain unresolved with their original first-failure
records and unknown exact causes. Independent acceptance of the residual
uncertainties remains required. M7C coverage-guided verification is still
outstanding. No integrated M7 acceptance, external deployment qualification,
device power-loss guarantee, EXP-002 qualification or v1 release is implied.

## Files and deliverables

- New common scenario `src/persistence/runtime/tests/integrated.rs`.
- Test-only fixture changes in `src/persistence/owner.rs`,
  `src/persistence/owner/tests.rs`, `src/persistence/owner/tests/m7d.rs`,
  `src/persistence/runtime/tests.rs`, `src/storage/mod.rs`,
  `src/storage/tests.rs` and `src/storage/exclusive/tests.rs`.
- Two executable regressions appended to `tests/server_runtime/authentication.rs`.
- Status and gate updates in README, ROADMAP and RELIABILITY; this review,
  [configuration ledger](m7g/configuration-coverage.tsv),
  [evidence reconciliation](m7g/evidence-matrix.md), previous/current
  inventories and [source manifest](m7g/tested-source.sha256).
  The [verification manifest](m7g/evidence.sha256) identifies private logs.
- Private evidence package contains command logs and statuses, preserved
  first failures, fixture/mount and identity records, inventory comparison,
  source and untracked checksums, complete review patch and patch SHA-256.

The review patch includes every scoped tracked change and new M7G file.
It excludes the pre-existing untracked M7C tooling. No Cargo dependency,
workflow, production feature or acceptance tag is changed. All changes
remain unstaged and uncommitted. Independent review is the next gate.


## Independent deterministic acceptance

[CI #77](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50908700254) completed successfully on exact reviewed candidate
`a97a886660b3f48f7e8f53d25754757111bd289f`.

| Test target | Passed |
| --- | ---: |
| Library | 396 |
| Executable | 12 |
| Server runtime | 42 |
| TCP integration | 28 |
| Total | 478 |

Zero failed and zero ignored tests. All five new integrated tests passed
on the independent host. Formatting, locked compilation, Clippy,
release compilation and benchmark script syntax checks passed.

Independent review accepts the deterministic R17 implementation and
the 36-configuration common scenario. The reviewed source manifest,
retained test inventory and configuration ledger were independently
reconciled. All prior 473 test names remain present.

Historical Redis comparison evidence retains its original provenance.
No fresh candidate-specific Redis comparison is claimed.

Coverage-guided M7C verification, historical residual-uncertainty
dispositions and final integrated M7 acceptance remain outstanding.
No host qualification, hardware durability or performance guarantee
follows from this acceptance.

## Subsequent integrated disposition

The outstanding M7C verification and historical residual-uncertainty disposition
are recorded in [M7 acceptance](M7-ACCEPTANCE.md). The original deterministic
review and first-failure observations above remain historical evidence.
