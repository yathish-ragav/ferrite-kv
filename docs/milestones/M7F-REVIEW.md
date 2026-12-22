# M7F observability engineering review

## Entry and scope

M7F entered on `m7/reliability` at `32caf43be0c4e52f81f77ea694ba065d3c4dc25c`,
matching the local upstream. The supplied accepted CI #74 run is
`50850630446`. All five local functional tag objects and peeled commits
match the RELIABILITY.md identity table. The entry listing contained exactly
452 accepted default Rust test names. The tracked working tree and index were
clean at entry. The pre-existing untracked M7C fuzz proposal, graph files and
fuzz directory were outside the scope of every edit, test and patch.

M7F implements R14–R16 under ADR-009. During entry examination the locked
Tokio 1.54.1 acceptance API was found to merge readiness, accept and registration
errors, hiding OS-accepted sockets whose registration fails. The user approved
application-observed successful `poll_accept` results and returned errors as
the observation boundary, retaining M7E policy and invariants. The distinction
is recorded in ADR-009 and RELIABILITY.md. No raw socket, network listener,
dependency, configuration requirement, credential label or per-key statistics
were introduced.

## Implementation and design decisions

- `src/metrics.rs` defines the closed 73-scalar schema and fixed field order,
  independent relaxed atomics, saturating counter and wide-gauge updates,
  monotonic age and duration observations, static backend/format/policy labels,
  sticky service/owner phase, fallibly reserved fixed formatting and the
  accepted-socket lifetime guard. A shared Store has one metrics instance.
  A persistent Queue creates one before recovery and passes that instance to
  its FileOwner and recovered exclusive storage. Library owner/replay paths
  without an observed runtime retain their interfaces.
- Listener metrics follow the successful registered socket and terminal accept
  error results, permit-acquire first pending poll and observed task joins.
  The accepted guard moves into the task and is borrowed by the connection
  handler, so setup failures, unpolled cancellation and unwind close an admitted
  socket once. The existing shutdown watch and timeout outcomes select the
  primary close reason. Auth denial, decoded frame, ordinary invocation/result,
  validation and completed-write boundaries retain their existing priority.
- Metadata recognizes only the exact ASCII-insensitive `INFO reliability`
  selector after the existing authorization gate. All original sections,
  descriptors, unsupported-selector and arity paths retain their wire bytes.
  The metadata path reads the instance directly, bypassing storage/expiry clock,
  FIFO and journal. Recoverable formatting failure has a fixed error reply.
- Storage uses the held accounting transition, existing victim classifications
  and expiry decisions. Rejected preparation is counted at the final typed
  return. Shared DEL/EXPIRE and maintenance account committed physical removals.
  The SET pressure plan classifies replacement at its existing decision time
  when available. Ordinary physical-residency SET without that decision time
  performs no new expiration sampling. Historical application has no live
  metrics instance attached. Persistent composite publication follows target
  installation and whole accounting, after partial-victim fault hooks.
- Queue records insertion, dequeue, executing, completed, discarded and lost
  replies with the existing permit/FIFO and owner completion checks. A typed
  rejection remains tagged through result delivery. A completed abandoned
  turn contributes backend metrics and lost reply count independently of the
  client's returned-result count. Owner progress age reads the timestamp of
  a completed progress event, independently of the authoritative watchdog
  deadline and scheduled idle wake. Fatal phase is sticky and counted once.
- FileOwner instruments the accepted record prefix, applied sequence, covered
  marker publication and successful/failed covering barriers. Replay counts
  semantic record application, then attaches metrics to live storage after
  recovery barrier and baseline publication. Floor-only publications contribute
  no covering-barrier event. Failure guards observe unwind without new I/O.
- The fixed schema maximum is checked at compile time. Formatting reserves
  3188 bytes, leaving the existing 2 MiB transactional encoder and reusable
  connection output buffer in place. Compile-time size assertions cover the
  4096-byte metrics instance, the added 64-byte handler/turn lifetime and timing
  state, and the two parts of the persistent turn observation budget. The
  focused encoder regression checks scratch and added output capacity against
  32 KiB. No benchmark or allocator/RSS performance claim is made.

## Tests and verification

The [R14–R16 evidence matrix](m7f/evidence-matrix.md) records 21 focused library
regressions and one retained metadata integration regression. The updated
[exact inventory](m7f/test-inventory.tsv) has 473 unique tests (393 library,
12 executable, 40 server-runtime, 28 TCP), including all 452 accepted names
and zero omissions or duplicates. Existing test assertions are retained. Two
existing private queue-test fixture expressions were adapted to the timestamp
and typed internal result channel; their oracles are unchanged.

Verification used Rust 1.100.1 and Cargo 1.100.1 on GNU/Linux x86_64, real
loopback and one private ext4 fixture root. The narrowed local verification
strategy was explicitly authorized. Final-source commands and outcomes follow.

| Command | Actual result |
| --- | --- |
| `cargo fmt --all` | PASS |
| `cargo fmt --all --check` | PASS |
| `cargo check --locked --all-targets` | PASS |
| `cargo test --locked m7f_ -- --nocapture` | PASS, 21 focused tests, 0 failed, 0 ignored (supported host) |
| `cargo test --locked --test server_runtime metadata_golden_replies_and_rejections_in_every_mode_and_backend` | PASS, one retained test with eight executable configurations (supported host) |
| `cargo clippy --locked --all-targets -- -D warnings` | PASS |
| `cargo test --locked -- --list` | PASS, 473 exact names, all 452 retained |
| `git diff --check` | PASS |
| Full concurrent `cargo test --locked` and `cargo build --locked --release` | Deferred to independent GitHub Actions infrastructure after review per entry authorization |

The first 14-test sandbox attempt failed with five passing and nine failing.
Eight cases encountered loopback permission denial or trusted-path failure
(including a lost readiness receiver after refusal). The transport regression
also used a one-byte invalid header that the decoder correctly retained as
incomplete. The fixture was corrected to supply a complete malformed header,
without changing parser behavior or deadlines. The supported-host 14-test
run passed. Subsequent 21-test runs passed, including the final reviewed
source. A preliminary compilation identified two ordinary type errors and a
deprecated atomic method. These were corrected. Preliminary Clippy identified
collapsible branching and a constant-only test assertion, both corrected.
Injected panic and diagnostic-sink failures in successful test logs are
expected and asserted. The initial sandbox failure is retained in private
verification evidence and is not treated as a successful test run.

## Remaining verification and risks

Independent engineering review and green CI remain required. The full default
concurrent suite, release compilation, broad crash campaigns, M7C fuzz tooling
and M7G integrated matrix were not executed locally under this authorization.
The focused matrix establishes event and wire oracles at tested checkpoints;
whole-process resource overhead, cross-platform execution and exhaustive
fault/configuration combinations are outside this local evidence. The original
M2–M6 functional baselines, ADR-006/008, ENG-001 closure, EXP-002 historical FAIL
and preserved M6F/M7B/M7E observations remain authoritative. M7C coverage-guided
acceptance remains pending. No M7G work is authorized by this review record.

## Deliverables and repository state

The [source manifest](m7f/tested-source.sha256) hashes exact Rust/test/benchmark
sources, fixtures, Cargo manifests and CI files including applicable new files.
The [test inventory](m7f/test-inventory.tsv) and [evidence matrix](m7f/evidence-matrix.md)
are review artifacts. The private verification package contains actual command
logs, previous failures, identity and source manifests, complete review patch,
patch SHA-256 and package SHA-256 manifest. All M7F changes are unstaged and
uncommitted. No staging, commit, push, dependency or CI-configuration changes.


## Independent functional acceptance

[CI #75](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50896072576) completed successfully on exact candidate
`b1496f9d27a505a146e6039d0c4db0e64cf21bf5`.

| Test target | Passed |
| --- | ---: |
| Library | 393 |
| Executable | 12 |
| Server runtime | 40 |
| TCP integration | 28 |
| Total | 473 |

Zero failures and zero ignored tests. Formatting, locked compilation,
Clippy, release compilation and benchmark script syntax checks passed.

Independent review accepts R14–R16. The connection-limit wait metric
is clarified at the observed first Pending acquisition poll, not as
proof of semaphore exhaustion. This clarification changes documentation
only; the verified production and test sources remain unchanged.

M7C coverage-guided verification, integrated R17 acceptance, historical
failure dispositions and host qualification remain outstanding.
