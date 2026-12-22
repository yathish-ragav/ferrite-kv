# M7C deterministic parser robustness review

## Entry and disposition

Entry was clean on `m7/reliability` at
`12656b4da5a19ca06202bc0e726b59692676d091`. Local upstream and the direct
`git ls-remote` branch query matched HEAD (0 ahead, 0 behind). `origin/main`
was `384f25003adcfd3dbe704e2469a9069956c682ad`. The exact-commit push-run
query confirmed [CI #70](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50792274598)
completed/success, including every Rust checks job step (job 156745220868).
M7B is independently accepted at that revision with 421 default tests.
All five annotated M2–M6 tag objects and peeled commits match the table in
[RELIABILITY.md](../RELIABILITY.md#status-and-baseline), and all targets are
ancestors of HEAD. The M7B supported-host and historical failure records,
ENG-001 closure, ADR-006, ADR-008, EXP-002 historical FAIL, research and host
qualification restrictions and CI filesystem safeguards are preserved.

The initial deterministic scope passed local verification with 429 tests.
Independent review accepted R5 and R6, including the library diagnostic
distinction below, at patch SHA-256
`0262370918e4c08a12cf4d958fb917056322d6a2208b0aa93f25e8787d8cc880`.
The [targeted follow-up](#targeted-follow-up)
records the additional persistent transport verification.
M7C integrated acceptance remains pending independent review, separately
approved fuzz tooling, coverage-guided executions and revision-specific green CI. No production
behavior, authentication, storage or persistence ordering changed. The only
changes to codec implementation files are private test modules and `cfg(test)`
work/capacity instrumentation. M7D remains separately gated.

## R5 — Decoder

The stateless reference parser in
[decoder/robustness.rs](../../src/protocol/decoder/robustness.rs) walks slices
from the beginning at every poll, uses standard unsigned decimal parsing and
independently checks header framing, count, declared bulk length, frame size,
terminators and exact payload bytes. The classification is complete, incomplete
or terminal, with exact request arguments and complete-prefix consumption.
The checked-in literal golden fixtures independently establish expected grammar
and error classes, including exact diagnostic variants for isolated violations.

Generator v1 uses unsigned 64-bit xorshift with successive XORs of shifts
left 13, right 7 and left 17. Initial decoder seed `0x9e3779b97f4a7c15`.
There are 10,000 generated cases alternating normal and pending mode; every
stream is at most 4096 bytes and each schedule at most 64 fragments. One-shot
and mixed fragments run for all cases, with byte-by-byte schedules for streams
up to 64 bytes and dedicated golden fixtures. Cases cover binary and empty
requests, leading zeros, malformed/truncated numeric and framing data, suffixes
and multiple frames, oversized declarations and the two network limit sets.

| Mode | Complete | Incomplete | Terminal | Total |
| --- | ---: | ---: | ---: | ---: |
| Normal | 1341 | 1323 | 2336 | 5000 |
| Pending | 1335 | 1319 | 2346 | 5000 |

`decoder_golden_and_limit_edges` exercises header (array and bulk), argument,
bulk and total frame boundaries at minus one, equal, plus one under normal,
pending and small custom limits. Large fixtures are separate, at most one
maximum frame plus a tiny suffix, within the two maximum frames plus one byte
reviewed limit. Oversized bulk declarations are rejected without supplying a
body. Invalid constructors include zero arguments, bulk and frame sizes and
header length below four. Exact frame-size fixtures include multiple bulk
strings, framing overhead and pipelined suffix. Unsigned length overflow is
checked by an isolated decimal exceeding 64-bit range.

At every incomplete poll input bytes and capacity are unchanged. Three repeated
no-growth polls preserve cursor, state, vector capacity and retained argument
pointers/lengths. Each nonempty retained argument has unique backing storage
separate from the caller buffer. On completion or final incomplete/terminal
state the moved `Bytes` is converted to `BytesMut` and its actual capacity is
checked against the payload length. The argument vector capacity is bounded
by the next power of two of the configured argument limit (minimum four).
Test-only thread-local counters check cumulative header-loop iterations
against supplied bytes plus one bounded header per poll; cumulative copied
payload bytes cannot exceed supplied bytes. The tests inspect state and
allocation capacity, and the source uses checked length arithmetic before
payload allocation. Caller-owned input remains a separate network bound.

### Diagnostic precedence observation

A single synthetic seed `competing-header-errors` records `*` followed by
30 ASCII zeros, CR, `!`, and a valid `*0` suffix. The header reaches the
32-byte limit at the CR. A direct diagnostic against the release library
recorded `coalesced=InvalidTerminator fragmented=HeaderTooLong first_fragment=32`.
Both are terminal errors, retain the supplied input, and dispatch no request
or suffix; the connection maps both to the same static protocol error and
closure. This establishes equivalent session classification, while the
observable library error variant depends on the competing violations and
fragmentation. The independent oracle compares terminal classification for
such ambiguous malformed data. The exact seed, schedule, SHA-256 and
regression provenance are in the corpus. No production correction was made.
Independent review accepted this distinction for competing malformed-header
violations. Diagnostic variants depend on supplied bytes; both outcomes are
terminal and preserve the accepted network contract. The corpus regression
remains authoritative and R5 deterministic verification is approved. The direct
diagnostic output SHA-256 is
`16c8401a2047b045fafe5240589ccffea20b3bc2e4d7023b4f4e7389987ab071`.

## R6 — Encoder

[encoder/robustness.rs](../../src/protocol/encoder/robustness.rs) independently
constructs a whole wire representation and parses it with a bounded response
parser. The parser consumes one response, bounds array count, recursion and
node work by the supplied wire and checks lengths and CRLF. Literal golden
wire vectors establish independent expected bytes. Success compares the entire
appended response, exact prefix, parsed typed value and per-response size.
Failure compares preexisting bytes, capacity and allocation pointer; late
invalid nested values follow an otherwise valid bulk. Test-only counters
bound actual visited nodes, depth and temporary allocation capacity (at most
twice the configured response limit). This is a structural/capacity check;
it does not measure allocator RSS or timing.

Generator v1 uses the same xorshift64 algorithm with seed
`0xd1b54a32d192ed03`. It ran 10,000 structured cases (7092 accepted, 2908
rejected), under the default and small custom response limits. Each generated
case checks at most 128 nodes and depth at most ten. Includes signed extrema,
null/empty bulk, arbitrary binary values, line errors, nested arrays, a late
invalid value and varied preexisting output. Golden fixtures cover 1023/1024/1025
array elements, depth 7/8/9, response bytes 2,097,151/2,097,152/2,097,153 and
zero limit constructors. Actual encoded lengths are checked independently.

## R7 — Streaming and failure isolation

All rows below passed in the ordinary concurrent suite. New tests reuse real
IPv4 loopback sockets, subprocess readiness and cleanup helpers, controlled
Tokio time or accepted manual owner/storage clocks. Existing assertions and
internal deadlines are retained. No M7B investigative repetitions were run.

| Test or existing group | Configurations and verified boundary |
| --- | --- |
| `authentication::parser_terminal_suffix_isolates_backends_and_preserves_committed_prefix` | Auth required, shared memory and AOF formats 1/2 × always/everysec/never (7 tuples). Rejected pending mutation and oversized declaration, successful AUTH with coalesced 1025-byte SET (normal limit transition), recoverable GET arity error, ordered GET, terminal malformed frame plus forbidden SET, partial SET plus EOF, coalesced AUTH/malformed suffix, observer progress, exact surviving journal bytes and one canonical sequence-1 SET, checked stop and reopen. |
| `terminal_pipeline_and_partial_eof_release_permit_without_later_effects` | Shared auth-disabled, one permit. Ordered committed SET/terminal error, no following mutation, permit reuse after protocol failure and partial EOF, exact value and PING on new socket. |
| `server::connection::tests::login_retires_auth_timer_but_coalesced_partial_frame_has_absolute_deadline` | Controlled duplex I/O, required auth at 14 s, successful reply and partial SET in same read, incremental CR after original login deadline, final LF at exact two-second frame deadline. Closure with zero mutations. |
| `storage::tests::adversarial::tcp::authentication_gate_preserves_shared_locks_clock_and_expiration` (extended) | Shared one shard, auth required, manual clock at deadline equality, accounting and shard locks held. Both pending and successful AUTH followed by malformed frame/forbidden SET, terminal error/EOF, existing zero executor/clock changes, unchanged clock floor, values, deadline, entries, payload and eviction cursor assertions retained. |
| `persistence::runtime::tests::denied_frames_do_not_observe_owner_clock_or_change_persistent_bytes` (extended) | Format 1 × always/everysec/never, controlled time at equality, no maintenance or scheduled sync. Pending and post-AUTH malformed frame with mutation suffix, terminal reply and EOF. Existing zero FIFO calls, all permits available, empty pending queue, zero clock reads, exact prefix/metadata/AOF bytes, next canonical SET and two reopen assertions retained. |
| Accepted auth runtime groups `fragmented_and_coalesced_login_and_terminal_suffixes_on_every_backend`, `pending_budget_thresholds_and_quit_on_every_backend`, `exact_pending_and_normal_framing_limits_on_every_backend`, `metadata_pending_budgets_and_protocol_limits_preserve_terminal_order` | Shared and default AOF format × all policies. Every login split, denial/credential budget thresholds, binary data, pending bulk/frame/header/argument limits, AUTH/QUIT precedence and pipeline order. |
| Accepted controlled server groups `deadline_includes_scheduling_and_ready_buffered_login`, `login_just_before_deadline_retires_timer_after_success_write`, `trickle_and_denials_do_not_reset_login_timeout`, `earlier_idle_and_assembly_deadlines_win_before_login`, `interrupted_success_write_cannot_dispatch_buffered_mutation`, `pending_connection_permit_is_reused_after_budget_exhaustion` | Auth deadline equality, scheduling, trickle, earlier deadlines, blocked response delivery, terminal permit reuse. |
| Accepted TCP groups `response_write_deadline_closes_a_backpressured_connection`, `shutdown_interrupts_a_partial_response_write`, `frame_assembly_deadline_does_not_reset_as_more_bytes_arrive`, `command_errors_are_static_and_allow_subsequent_requests`, `listener_can_serve_multiple_clients_with_the_connection_handler` | Real sockets, ordered pipelines, partial writes/backpressure, assembly timeout, command-level failures and competing clients. |
| Accepted `persistence::runtime::tests::authentication_is_local_even_with_every_fifo_permit_occupied` | Saturated FIFO remains unchanged by pending/connection-local requests; existing authorized admission and cleanup assertions retained. |

The larger R17 cross-product (all 36 combinations, full memory pressure,
clock/shard scenarios and fault boundaries) remains for its designated
milestone. R7 coverage-guided campaigns have not run. The separate tooling proposal remains pending approval.

## Corpus and inventory

[Corpus v1](../../tests/fixtures/resp2-corpus/manifest.tsv) contains 19 synthetic
seeds with SHA-256 of decoded bytes, classifications, complete-prefix counts,
limit selection and mixed schedule. All 19 hashes were independently verified
using the documented Python command. Every seed is replayed in the default
suite with one-shot, recorded mixed and byte-by-byte fragments. No production
traffic, credentials, database data or generated fuzz campaign artifacts are
stored in the corpus. Manifest SHA-256
`4dfcea680e3053bff84088ba88403563f7920068c3020a4012cf6d9317f9639d`.

`cargo test --locked -- --list` was run on the clean exact M7B HEAD before
editing and on the tested source after implementation. The
[complete inventory comparison](m7c/test-inventory.tsv) contains 421 retained
names, 8 added, 0 missing (429 total). The accepted counts were 348 library,
7 executable, 39 runtime integration and 27 TCP integration. The final counts
are 354 library, 7 executable, 40 runtime integration and 28 TCP integration.
No baseline test is ignored or removed. The two extended baseline tests retain
all their prior assertions; only a trait import was expanded for EOF checks.

Inventory SHA-256 `f84f7933ec3574072b32d27495627b42702065469aba28b721dc534b6c74348a`.

## Verification evidence

2026-12-21, Linux x86_64 GNU 6.8.0-149-generic, Rust 1.100.1
(`20ddd0171 2026-11-25`), cargo 1.100.1 (`3acc79c0c 2026-11-05`). Real
host `/tmp` and repository filesystem are ext4 with root-owned trusted path
components. The sandbox maps `/` and `/home` to nobody and denies loopback
bind; the supported-host run used the ordinary concurrent Rust harness with
real loopback and trusted ext4, without modifying assertions or CI setup.
Cargo.lock SHA-256 `19deea3a46a2ace17fd82f5bc0e2b78f2042fa7a19a559b6008880a5195be830`.
The [tested-source manifest](m7c/tested-source.sha256) lists every changed
source/test/corpus file and the unchanged Cargo and CI files against the entry
commit. SHA-256 `2b66a25c179909813aaaf23336601caa88076d3a45bfc700049edcfb4ed3036a`.

| Command | Result |
| --- | --- |
| `cargo fmt --all` | PASS |
| `cargo fmt --all --check` | PASS |
| `cargo check --locked --all-targets` | PASS |
| `cargo test --locked` | PASS, 354 + 7 + 40 + 28 = 429, zero failed/ignored; doc tests 0 |
| `cargo clippy --locked --all-targets -- -D warnings` | PASS |
| `cargo build --locked --release` | PASS |
| `git diff --check` | PASS |
| Focused protocol final group (`cargo test --locked protocol:: -- --nocapture`) | PASS, 34 tests, 20,000 generated cases and 19 corpus rows |
| Focused real runtime tuple regression | PASS, 7 tuples |
| Focused TCP permit and EOF regression (supported host) | PASS |
| Focused controlled post-login deadline regression | PASS |
| Test inventory comparison and decoded corpus SHA-256 verification | PASS |

Recorded development attempts: initial decoder, encoder and corpus focused
runs passed. An intermediate test compilation failed (E0599 missing
`AsyncReadExt` import); the import was added. A sandbox TCP-focused attempt
then failed at bind with OS code 1 (`PermissionDenied`) before the scenario
ran. Direct supported-host execution passed after permission escalation.
An initial standalone diagnostic compile command used the wrong Cargo artifact
path and did not run; correcting the path produced the diagnostic output
above. No unexplained test failure occurred on the supported host. The final
ordinary concurrent test suite ran once, without investigation repeats or
retry-until-green. Historical M6F Busy/WouldBlock and M7B readiness observations
and exact causal uncertainty remain recorded separately in M7B.

Raw command logs are retained locally at `/tmp/ferrite-m7c-*.log`. Their
identities, recorded before documentation updates, are below. The source
manifest is reproducible from this patch and unchanged entry files.

| Evidence | SHA-256 |
| --- | --- |
| `baseline-list.log` | `6efabe1bd2e20fe7b076a18ddca5e9d73f68a84a0017dccc774031d2d0d08e23` |
| `final-list.log` | `3bc8c79394b91af7196774ada1f959720ecfaa67948406f80c5f53f48fb91e34` |
| `full.log` | `1e19de2ab82a01b9dc51c74c8a08680abce2845280129d05b6822fd6f8e0b000` |
| `focused-protocol-final.log` | `5283e6cf3f0a4d043d50236353ca01d44d025261965018ea83f28b265b4b62d4` |
| `clippy.log` | `5b3b0042279b32ae39d1a17e747e68055c9d08e7de6dfd1354e5ff5b7fcf0847` |
| `release.log` | `36a6529f67ff96f7c2c568d9c88562cfab0a6a57f8e29233d2990238f526804e` |
| Release executable | `3ddde4050add890d7ed5eef79609f3a40c8471a0fde50ed5cc2778404543be06` |

Residual limitations include finite generated streams, bounded deterministic
work/capacity assertions rather than allocator/RSS profiling, the diagnostic
precedence observation, no coverage-guided results, the historical unresolved
causal schedules and outstanding integrated matrix. No measured performance,
experimental qualification, hardware durability or production-readiness
claim follows from this verification. All modifications remain unstaged and
uncommitted for independent engineering review.


## Targeted follow-up

The supported-host follow-up passed all 430 default Rust tests:

| Target | Passed |
| --- | ---: |
| Library | 355 |
| Executable | 7 |
| Server runtime | 40 |
| TCP integration | 28 |
| Total | 430 |

All 429 previously reviewed names were retained. One authenticated
persistent transport regression was added. No test failed or was ignored.

The regression verifies frame-assembly and response-write deadlines,
connection permit reuse, independent client progress, absence of unintended
persistent mutations, exact journal effects and recovery.

The complete follow-up review patch SHA-256 is
`62b82cac36a2e337d9e892db844481c89a045b687e202eadfa2b3c16cd251503`.

The follow-up inventory is recorded in
[followup-test-inventory.tsv](m7c/followup-test-inventory.tsv).
The current deterministic source identity is recorded in
[deterministic-source.sha256](m7c/deterministic-source.sha256).
The earlier tested-source manifest remains historical evidence.

This checkpoint contains deterministic verification only.
Separate tooling preparation is excluded from the commit.
Coverage-guided verification, revision-specific CI and overall M7C
acceptance remain pending. M7D is not authorized by this checkpoint.

## Subsequent final hosted verification

The outstanding final verification passed in hosted verification #3, with
standard CI #84 also green on the same revision. See [M7 acceptance](M7-ACCEPTANCE.md)
for the evidence identity, earlier incomplete verification and its disposition.
