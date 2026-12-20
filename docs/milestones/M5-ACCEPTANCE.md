# M5 security — integrated verification

**M5 is functionally accepted.** M5E passed independent engineering review
and [CI #56](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50593481906) at revision
`4a3c151dfcdab0a197749800f52c2138bb9acdf6`, identified by the
`m5-functional-baseline` tag. This acceptance establishes neither production
readiness nor external deployment qualification. This record reconciles [S1–S14](../SECURITY.md#deterministic-regression-matrix)
with the integrated implementation and [ADR-007](../adr/007-authentication-and-authorization.md).
External deployment remains unqualified. M2–M4 retain their functional
acceptance, ENG-001 remains closed within M4 scope, and EXP-002 retains its
historical FAIL and outstanding research qualification.

## Entry identity

The index and working tree were clean at entry on `m5/security`. HEAD,
`origin/m5/security` and the live remote branch matched. The live and local
annotated tag objects and peeled commits matched, and each tagged commit
is an ancestor of HEAD. The GitHub push-workflow lookup for the exact M5D
SHA returned completed/success, [CI run #55](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50522708522).

| Checkpoint | Commit |
| --- | --- |
| M2 `m2-functional-baseline` | `0e6d5e2806be757d7288cc1ae6f7df31086f86d7` |
| M3 `m3-functional-baseline` | `7a0fafbaf546cdca7d5f881565f1068166f464aa` |
| M4 `m4-functional-baseline` | `4f33febbbb1bde732079d49848c3adeb872bc8f4` |
| M4 merge | `0c8a6c17224c859d29ae87d77af77c9b50869baa` |
| M5A, CI #52 | `c104f65abbc794d611070b32611910af2db6b0f3` |
| M5B, CI #53 | `c0ad8f3b44fd5efab9a397a8971d92ebfd0ffeab` |
| M5C, CI #54 | `30dc1522a50430e9865f87e8571fb484c92c586a` |
| M5D, CI #55 | `7bf3088380cde76dde99f31872c8a5d8f9155bf9` |
| M5E, CI #56 | `4a3c151dfcdab0a197749800f52c2138bb9acdf6` |

The M2, M3 and M4 tag objects respectively are
`c6b87ac3174a25cb0c3472dee6dfd4ee62242211`,
`b9db412284a24d84009801904feba6d80e1fa726` and
`aec3cfcfd20166082b8992f78a60099c71e0ff7f`.
The tested M5E source is the uncommitted patch on the M5D base. The
executable digest and implementation patch digest below identify the tested
working tree. CI #55 covers the base revision.

## Integrated findings and changes

The review of [interface eligibility](../../src/config/security/exposure.rs)
found that the existing subnet-identifier check required the target to be
assigned on the same interface. A target assigned on a different interface
could therefore be the subnet identifier of a broadcast subnet through /30.
The corrected check rejects the matching network identifier across these
interface records, including down interfaces. Its synthetic regression uses
one eligible assignment and a second overlapping subnet, testing both up
and down flags. The existing /31 and /32 rules retain explicit broadcast
checks. Only synthetic interface snapshots exercise external eligibility.

The existing IPv6 loopback tests covered configuration and simulated
endpoints. A new real TCP process regression checks the actual `::1` listener
and nonzero assigned port, login, authorized PING, QUIT closure and fresh
socket authorization in both modes on memory, always, everysec and never.
The existing invalid-security startup test now repeats every case under all
three AOF policies. Its snapshots compare names, device/inode identities and
bytes before and after every failed initialization or reopen, including a
stale temporary. No new dependency or persistence protocol is required.

## S1–S14 reconciliation

The default suite executes the accepted M2–M5D tests and the regressions
above. Wire cases applicable to each backend run on memory and the three
AOF policies using real loopback sockets. Disabled and required modes are
both exercised. Shared transport schedules use controlled time and scripted
I/O, while FIFO and file-owner tests isolate the persistent boundary. These
complementary oracles cover the common gate independently of durability
policy. The following paths identify the test sources and the checks that
establish each requirement within the local environment.

| Requirement | Integrated evidence and observation |
| --- | --- |
| S1 · Credential ownership and loading | [File tests](../../src/config/security/file/tests.rs) exercise native names, lengths, alphabet, links, special files, permissions, overlap, interrupted/short reads and injected entry/handle mismatch. `read_credential` probes through EOF with 65 bytes of scratch. [Policy tests](../../src/config/security/tests.rs) reject forbidden overrides. Read-only descriptor traversal and static startup errors were reviewed. The non-GNU/Linux test is conditional, and wrong UID is injected into metadata. |
| S2 · Startup side effects | [Runtime security tests](../../tests/server_runtime/authentication.rs) reject invalid paths, literal overrides, exposure combinations, unsafe modes and AOF overlap before initialization or reopen under every policy. Snapshots preserve names, identities and bytes including stale temporaries. Valid credentials with failed recovery never yield readiness. Recovered initialization after later bind failure remains reopenable and the owner lock is released. Invalid exposure in memory also fails before bind. |
| S3 · Redaction | `payload_debug_redacts_nested_values_and_partial_auth` checks nested and alternate Debug, including a partially decoded candidate. Runtime checks inspect stdout/stderr for credential, path and payload sentinels, including trace logging and rejected metadata. Static join diagnostics omit panic contents. AUTH candidates are consumed before async dispatch and never enter an effect. The client fixture checks raw, hex and base64 credential sentinels in captured output before cleanup. Arbitrary application data and process-memory retention remain outside the auth-path guarantee. |
| S4 · Equality | `comparison_is_called_once_only_for_fixed_width_candidates` checks the first, middle and last differing byte, length rejection and disabled mode with the test-only call counter. `authorization_precedence_and_binary_candidates_on_every_backend` checks exact wire replies and candidate forms. Integrated optimized comparison inspection appears below. |
| S5 · Authorization | The [connection tests](../../src/server/connection/tests.rs) and runtime precedence fixture verify all ordinary and metadata forms, malformed command arguments and binary names receive NOAUTH before parsing. Memory executor and persistent queue counters stay zero for local and denied requests. A held shard/accounting lock and saturated FIFO independently confirm no backend entry. Authorized and disabled parser semantics remain covered. |
| S6 · Ordered login and isolation | `fragmented_and_coalesced_login_and_terminal_suffixes_on_every_backend` splits the login at every byte, checks mixed denials, a larger coalesced SET, binary reads, repeat AUTH, terminal suffix suppression and independent sockets. Controlled interruption of the success write suppresses a buffered mutation. Rotation and two reopens preserve previously authorized data and reject the prior password. |
| S7 · Counters and QUIT | `pending_budget_thresholds_and_quit_on_every_backend` verifies three failed AUTHs, eight denied frames, mixed counters, success below both thresholds, QUIT arity and close. Failed or wrong-arity repeat AUTH revokes. `pending_connection_permit_is_reused_after_budget_exhaustion` verifies admission resumes after closure. |
| S8 · Framing | `exact_pending_and_normal_framing_limits_on_every_backend` checks 4096/4097-byte frame, 1024/1025-byte bulk, 64/65 args, 32/33-byte headers, oversized declarations, null/inline/invalid framing and silent partial EOF. A valid login switches to ordinary limits, including 1 MiB candidates and excess rejection in both authorized modes. Terminal protocol errors discard a buffered login. Reviewed read capacity and decoder growth cap the pending backing allocation. |
| S9 · Resource lifetime | Controlled monotonic tests check admission timestamp, equality, before deadline, ready buffered login, trickle, earlier idle/assembly deadlines, interrupted success and write timeout, stop and watch closure. Listener tests check admission before accept, permit ownership, graceful drain, forced cancellation and join. Shared timing applies before any backend call. Owner and maintenance supervision retain their existing fatal-stop tests. |
| S10 · Backpressure and cancellation | [Shared lock test](../../src/storage/tests/adversarial/tcp.rs) proves local replies with both guards held and zero clock observation. [Persistent queue tests](../../src/persistence/runtime/tests.rs) saturate all 16 permits, allow local replies, admit only authorized work, cancel waiters and preserve inserted turns. Existing paused mutation, cutoff, fatal append/owner, watchdog and TCP cancellation tests passed. Dropped pre-insertion work leaves no mutation, while handed-off turns retain owner responsibility. |
| S11 · Data integrity | The same shared test holds clock at deadline equality and verifies values, deadline, charges, cursor and clock floor unchanged. `denied_frames_do_not_observe_owner_clock_or_change_persistent_bytes` isolates scheduling/maintenance after a recovery barrier for each durability policy, checks zero calls, all permits, unchanged AOF, metadata, prefix and clock reads, then decodes exactly one subsequent canonical SET and reopens twice. Owner/replay and M4 crash, corruption, accounting and repair tests remain passing. Recovered storage checks complement the byte-level oracle. |
| S12 · Metadata | `metadata_golden_replies_and_rejections_in_every_mode_and_backend` checks exact wire bytes for all supported forms, order, continuation, forbidden selectors and mutation attempts. The independent descriptor fixture and `metadata_descriptors_match_exact_encoder_budget` check all seven fields and exact 638-byte bound. INFO and CONFIG change only the documented AOF fields. Metadata never reaches the executor or owner in the controlled boundary tests. |
| S13 · Exposure and identity | [Policy tables](../../src/config/security/exposure/tests.rs) check literal families, masks, assignment uniqueness, flags, subnet/broadcast rules, point-to-point destinations, scope and enumeration errors. The new cross-interface network-identifier regression closes the gap above. [Listener tests](../../src/server/listener.rs), [bound handler](../../src/server/connection/tests.rs) and [persistent startup tests](../../src/server/persistent.rs) verify endpoint matching, legacy restrictions, repeated validation, simulated lookup/identity failures and post-recovery drain. The new IPv6 process regression complements existing IPv4 real loopback coverage. |
| S14 · Client compatibility | The pinned [AUTH and metadata fixture](../../tests/differential/redis_authentication.py) passed on Redis in both modes and all eight FerriteKV mode/backend combinations. It checks actual redis-cli PING, replies and stderr, reconnect, failed reauthentication, help, explicit INFO/CONFIG and wire QUIT. Separate setup and AUTH-prefixed workload sockets replay source-derived RESP2 client behavior without a timed workload. |

### Reviewed boundaries and M4 preservation

- Startup resolves security settings before store allocation or queue/owner
  startup. The credential is shared by immutable `Arc` only on the serving
  side. Recovery precedes bind. `BoundListener` owns its internally created
  socket, configuration, policy and verified endpoint. Requested/actual
  snapshot checks and accepted-stream endpoint equality precede dispatch.
  Legacy callbacks and connected-stream entry points retain loopback checks.
- `Session` receives the accept timestamp and enforces 15 seconds, three
  failed AUTH attempts and eight denials. Pending frame and bulk limits are
  4096 and 1024 bytes. Normal limits return after the complete success write.
  The shared handler decodes one frame, checks stop, classifies and awaits
  one bounded response before proceeding. Shutdown wins ready polls.
- Only an authorized ordinary request can invoke an executor. AUTH, QUIT,
  denials and metadata cannot reserve a FIFO slot, observe storage time or
  enter persistence. Authorized persistent PING/ECHO retain the serving
  check. The owner receives storage configuration, never credential state.
- The [M4 contract](M4-ACCEPTANCE.md) retains mutation validation, append
  before apply, and policy-dependent release. `always` requires its barrier,
  `everysec` schedules synchronization from the first dirty append, and
  `never` has no mutation or shutdown barrier. Metadata clock-floor barriers
  remain independent under all policies. Absolute expiration, recovery
  before readiness, corruption rejection and explicit offline tail repair
  retain the M4 tests and implementation. Missing replies remain uncertain.

## Dependency, license and optimized comparison review

The locked delta from the M4 tag matches the accepted
[M5B](../SECURITY.md#m5b-dependency-decision) and
[M5D](../SECURITY.md#m5d-dependency-decision) provenance. The four cached
registry archives (subtle 2.6.1, nix 0.31.4, memoffset 0.9.1 and autocfg
1.5.1) match their locked checksums. The resolved feature trees confirm
subtle with no features, GNU/Linux nix with `dir`, `fs`, `user` and `net`
plus `socket`/`memoffset`, memoffset's empty default and autocfg only as
its build dependency. Tokio `test-util` appears only in the dev-enabled
tree. There is no M5E dependency change. The [notices](../../THIRD-PARTY-NOTICES.md)
cover BSD-3-Clause for subtle, MIT for nix and memoffset, and the selected
MIT option for dual-licensed autocfg. Redistribution must include the
applicable notices. The accepted review of existing dependencies is reused.

The local x86-64 release built with rustc 1.100.1 / LLVM 23.1.5 was inspected
using `nm`, `objdump` and `readelf`. `Session::classify` calls
`Credential::matches` at `0x14dbd0` (call at `0x170e89`). The comparator
checks public length against 64, loads both bytes per index, uses `sete`,
calls the subtle barrier and ANDs into the accumulator. The conditional
loop branch compares the index to 64. Relocation `0x1fdcf0` resolves to
`subtle::black_box::<u8>` at `0x16f8e0`, which stores and reloads a byte.
The final accumulator passes through the same barrier and its boolean
controls the caller. No mismatch-dependent early exit appears in this
specific optimized path. Compiler, architecture and microarchitectural
behavior remain limitations, including upstream issue #156.

The source scan and M5 source review found no unsafe FerriteKV Rust.
The credential invokes only the safe fixed-width slice `ct_eq` path and
converts the resulting Choice. Arbitrary Choice construction and conditional
selection implicated in subtle issue #155 remain outside this path. The
safe nix descriptor and typed interface APIs contain dependency-managed
FFI/unsafe boundaries; `getifaddrs` owns and releases the returned list.
The accepted dependency-level unsafe-code and provenance decisions remain
applicable. No exhaustive dependency re-audit or constant-time guarantee
follows from this inspection.

## Local verification and test inventory

GNU/Linux 6.8.0-149-generic x86-64, rustc `1.100.1 (20ddd0171 2026-11-25)`,
Cargo `1.100.1 (3acc79c0c 2026-11-05)`, Python 3.10.12. Authorized execution
used real loopback sockets, `FERRITE_TEST_EXT4_ROOT=/tmp` and ext4 mounted
`rw,nosuid,nodev,relatime,errors=remount-ro`.

| Command | Result |
| --- | --- |
| `cargo fmt --all` | Passed |
| `cargo fmt --all --check` | Passed |
| `cargo check --locked --all-targets` | Passed |
| `cargo test --locked` | 344 passed, zero failed or ignored |
| `cargo test --locked --example exp002` | 23 passed |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo build --locked --release` | Passed |
| `python3 -B -m unittest discover -s tests/differential -v` | 17 passed |
| `python3 -OB -m unittest discover -s tests/differential -v` | Same 17 passed |
| `git diff --check` | Passed |

| Default suite | M5D | M5E |
| --- | ---: | ---: |
| Library | 273 | 274 |
| Executable unit | 7 | 7 |
| Runtime integration | 35 | 36 |
| TCP integration | 27 | 27 |
| Doc tests | 0 | 0 |
| **Total** | **342** | **344** |

The pre-edit `cargo test --locked -- --list` inventory and passing names in the
final run contain distinct names. Set comparison found zero removals and two
additions, `config::security::exposure::tests::subnet_identifier_on_another_interface_is_rejected`
and `authentication::ipv6_loopback_preserves_authentication_and_listener_identity_on_every_backend`.
The existing startup test includes the expanded policy matrix. There are
384 unique tests across default Rust, the example and Python self-tests.
The optimized Python run repeats its 17 names. Parameter combinations and
Redis campaign comparisons are counted separately.

## Redis 6.0.16 correctness and client fixtures

The [M4 procedure](M4-ACCEPTANCE.md#redis-6016-correctness), unchanged
[differential runners](../../tests/differential/README.md) and the accepted
external `persistent.py` adapter ran against the locked release. The pinned
Ubuntu split-package symlink reports Redis 6.0.16, build `d6ed09173b889769`.
Both package hashes and Redis server/CLI executable hashes matched the
accepted reference. The M2/M3 runners removed the deliberately invalid
inherited shard selector. AOF and authentication overrides were absent in
the default campaigns. The adapter initialized a fresh ext4 directory for
each persistent child and checked the database and shutdown marker. Redis
remained persistence-disabled. All six M2 reports were byte-identical and
matched accepted M4 workload and final-state digests, with sizes 18, 10, 7.
All four M3 reports passed the independent TTL brackets.

| Campaign | Runs | A | B | C | T | D / E | Clean child exits per run |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| M2 memory | 3 | 3164 | 10 | 2 | 0 | 0 / 0 | 8 |
| M2 AOF | 1 per policy | 3164 | 10 | 2 | 0 | 0 / 0 | 8 |
| M3 memory | 1 | 50 | 5 | 0 | 7 | 0 / 0 | 2 |
| M3 AOF | 1 per policy | 50 | 5 | 0 | 7 | 0 / 0 | 2 |

The M5 authentication/client fixture passed both Redis modes and all eight
FerriteKV combinations. Redis ran on private Unix sockets with TCP off;
FerriteKV used ephemeral loopback. Credentials were disposable, generated
for the fixture, and excluded from retained evidence. All ten children
exited cleanly. The fixture pins the server and CLI hashes, checks exact
wire replies, typed metadata, CLI stdout/stderr and help, and verifies
closure. The fixture does not execute redis-benchmark.

Intentional differences retain the [M5 contract](../SECURITY.md#redis-6016-compatibility-evidence):

- Redis accepts username/password AUTH and retains prior authorization after
  a failed repeat. FerriteKV requires password-only AUTH and closes on failed
  repeat, uses a fixed-width configured credential and enforces per-socket
  budgets. Disabled AUTH and arity wording differ. Pending ordinary commands
  are masked by NOAUTH, including malformed command arity and unknown names.
  QUIT requires exact arity. Inline, HELLO and RESP3 remain unsupported.
- INFO and CONFIG expose only fixed documented fields. COMMAND lists 14
  descriptors, including QUIT, with minimal flags and empty categories.
  Wildcards, runtime configuration writes, credential selectors, nonzero
  database selection and ACL modes are excluded. Redis-cli warning and
  exit status alone cannot establish successful authentication.
- M2 SET NX and TYPE remain intentional differences. Error wording is
  server-specific. Exact live DBSIZE may differ during Redis deferred
  expiration. Deterministic FerriteKV tests cover signed overflow, rollback
  and exact millisecond boundaries outside the differential oracle.

## Evidence identity

Private evidence directory `~/Developer/ferrite-evidence/m5e-verification.tbG7w5g6/`.
The record contains entry refs, the CI lookup, test inventories, commands,
logs, feature trees, dependency/reference hashes, disassembly, relocations,
raw correctness reports and the implementation patch. `SHA256SUMS` covers
these materials. `FINAL-SHA256SUMS` binds the manifest and final review diff.
Run `sha256sum -c SHA256SUMS` and `sha256sum -c FINAL-SHA256SUMS` there.
The reports identify HEAD and the tested executable, with the patch separately
identified. These hashes give local provenance without cryptographic
source-to-binary attestation.

| Artifact | SHA-256 |
| --- | --- |
| Release FerriteKV | `b62e1c21196e163f9c967790b36dd18dab3981e24f0a9a6417ce8d0a16e265cf` |
| Implementation patch | `c82f91bca71eb76fa928f56ed0143e26e611be7b335950af594b750542608531` |
| Cargo.lock | `19deea3a46a2ace17fd82f5bc0e2b78f2042fa7a19a559b6008880a5195be830` |
| Redis server symlink target | `863e4221e24830415c0e1d052a254e0bdb57a61425d9dcbd5f1b71997dfecd1a` |
| redis-cli | `3577d41f5de7ff2dfd10431c365b920d4a445b34133cfd89f810f3387f7e9542` |
| Each M2 report | `5bb3735a451c2aebe750ac23820a696c49477cbf169a7469ce1e20db3484397b` |
| Default M3 report | `2fcba4472d84cbc8909944a3437834400f5476cdd0e4bc10a6652388e6599bee` |
| SHA256SUMS | `568641384d963e241bfd3ef870fbf944e59fdd1affdd072f9fe964687fc49623` |

## Residual risks and independent gate

- Authenticated transport remains plaintext TCP, without server identity,
  confidentiality or replay protection. All authorized clients have full
  shared authority. Per-socket budgets leave reconnect/distributed guessing
  and connection saturation risks. Enforce launcher credential presence and
  network isolation, source restrictions and trusted tunnel boundaries.
- Credential syntax cannot establish entropy. Trusted local filesystem,
  service account and exclusive provisioning are required. Bind-mount
  aliases and concurrent changes remain excluded deployment conditions.
  Dropped buffers may retain bytes. No zeroization or timing guarantee follows.
- External address checks are snapshots. The actual external bind path,
  interface changes, routing and firewall behavior were deliberately left
  unexercised on host external addresses. Synthetic addresses and real
  loopback prove policy/identity controls within the tested boundaries.
  The unsupported-target loader case remains conditional. Independent
  deployment review is required for any external path.
- Frame, connection, queue and logical payload bounds do not bound RSS,
  scheduling, disk growth or recovery time. M4's filesystem, clock, crash
  model, power-loss and recovery limitations remain in force. Finite tests
  and injected failures leave other schedules and hardware faults possible.
- The existing dependency provenance applies to the locked versions.
  Disassembly on one compiler and host leaves compiler, microarchitecture and
  dependency behavior limitations. M7 reliability and M8 research work remain
  separately gated. No production-readiness evidence is established.

M5 functional acceptance is complete. Further implementation requires
separate milestone authorization. M6 implementation and any research qualification, timed
benchmark or readiness rehearsal remain outside this increment.
