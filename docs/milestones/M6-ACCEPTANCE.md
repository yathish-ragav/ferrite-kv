# M6 integrated memory management verification

**M6A–M6F are independently accepted. M6 is functionally accepted within
the defined memory management contract.** This record reconciles the
[M6-01–13 matrix](../MEMORY.md#deterministic-acceptance-matrix) and
[ADR-008](../adr/008-memory-accounting-and-eviction.md) on 2026-12-20.
M2–M5 retain their functional baselines. ENG-001 remains closed within M4.
The original EXP-001 and EXP-002 artifacts, EXP-002 historical FAIL,
disabled primary execution and reporting, and outstanding host qualification
are preserved.

## Entry identity and accepted revisions

At entry, the index and worktree were clean on `m6/memory-management`.
HEAD, the local upstream tracking ref and live `git ls-remote` agreed at
`aeb769ec59278b8b4e3106344f68f60e3f29075d`. The local and remote annotated
tag objects and peeled commits matched. Each tagged commit is an ancestor
of HEAD, with the baseline commits in milestone order.

| Baseline tag | Annotated tag object | Peeled commit |
| --- | --- | --- |
| [M2](M2-ACCEPTANCE.md) `m2-functional-baseline` | `c6b87ac3174a25cb0c3472dee6dfd4ee62242211` | `0e6d5e2806be757d7288cc1ae6f7df31086f86d7` |
| [M3](M3-ACCEPTANCE.md) `m3-functional-baseline` | `b9db412284a24d84009801904feba6d80e1fa726` | `7a0fafbaf546cdca7d5f881565f1068166f464aa` |
| [M4](M4-ACCEPTANCE.md) `m4-functional-baseline` | `aec3cfcfd20166082b8992f78a60099c71e0ff7f` | `4f33febbbb1bde732079d49848c3adeb872bc8f4` |
| [M5](M5-ACCEPTANCE.md) `m5-functional-baseline` | `b012343bf5ae1e2662f122a9eab880179c7ad212` | `4a3c151dfcdab0a197749800f52c2138bb9acdf6` |

The M5 merge and M6A entry is
`566525d571be642a6f1e7ca71b86d94208635e7c` (CI #59).
The independent reviews of M6A–M6D are recorded in the memory contract
and ADR-008. M6E independent review was confirmed by the milestone
authorization. The GitHub push-workflow lookup for each exact M6 revision
returned completed/success for the indicated run.

| Increment | Accepted revision | Verified CI | Accepted default Rust tests |
| --- | --- | --- | ---: |
| M6A architecture | `94492c768c55cdb8bba4e57ca8b5eac5a818b78c` | [#60](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50598380901) | 344 |
| M6B accounting and index | `5c884c67159668798ce7785d816d28bc6aa9f617` | [#61](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50600815354) | 355 |
| M6C codec | `7495add9e1741dd32e35cdc42909d69732147cab` | [#62](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50603340620) | 366 |
| M6D atomic storage and replay | `29641061e51050d02022a0b3cd324efe4707943a` | [#63](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50606009912) | 389 |
| M6E file owner and runtime | `aeb769ec59278b8b4e3106344f68f60e3f29075d` | [#64](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50622201164) | 405 |
| M6F integrated verification and ownership correction | `89883ad1078beccf5d47a49a334bb5b6cb4e186d` | [#65](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50627831826) | 413 |

The final combined patch matched the independently reviewed working-tree
digest, and both supported-host manifests verified before commit. GitHub
push CI #65 completed successfully for the exact implementation revision.
The annotated `m6-functional-baseline` tag identifies that verified commit,
not a subsequent documentation-only revision or a production release.

The original M6F working-tree patch added a test-only scratch allocation
failure checkpoint and regression. Its before/after release hashes matched.
The corrective working-tree patch changes production ownership release
and adds seven tests. Public interfaces, dependencies, production
filesystem validation and ext4 CI infrastructure retain their accepted
behavior. The corrected release digest differs from the original.

## Integrated source and evidence matrix

The rows record the original M6F integrated suite and source evidence,
supplemented by the corrective ownership results below. The tests use
controlled schedules, clocks, draws or byte fixtures. The memory contract
specifies each individual obligation.

| ID | Integrated evidence and observation |
| --- | --- |
| M6-01 Accounting | [Storage](../../src/storage/mod.rs), [memory arithmetic](../../src/storage/memory.rs) and [expiration](../../src/storage/expiration.rs) keep exact local and global R/P/V and derive A in u128. Common insertion, overwrite, TTL link/unlink and charged removal update actual resident totals. [Memory tests](../../src/storage/tests/memory.rs) independently reconcile physical maps, empty/binary keys, replacement, limits, TTL transitions, duplicate removals and snapshot lifetime. [Eviction tests](../../src/storage/tests/eviction.rs) cover each ceiling, retained snapshots and sparse high-water capacity. [Composite tests](../../src/storage/exclusive/tests/composite.rs) reconcile replay and charged removals. |
| M6-02 Budgets | `m6_budget_wide_arithmetic_and_remainder_at_all_topologies`, `m6_elastic_admission_and_disabled_index_at_every_shard_count` and `m6d_local_pressure_and_empty_shard_starvation_all_topologies` exercise all 64 topologies, remainder, borrowing, small nominal shares and saturated empty destinations. Global R/P/A constrain either planner, with no hard per-shard quota. Distinct-shard contention and the replay model cover changed routing and lower ceilings. |
| M6-03 Recency | [Resident index](../../src/storage/resident_index.rs) advances logical shard-local stamps on live GET/TTL, each live EXISTS argument, SET and positive live EXPIRE. `m6_recency_carry_saturation_and_shard_only_touches` covers carry, saturation, duplicate arguments, empty values, unrelated shards, accounting-free GET/TTL, misses and rejection. Binary ties and cancellation are verified by eviction tests. Recency is applied before response writing, so losing a read reply retains its touch. Private replay resets stamps and clocks. Deletion, maintenance, DBSIZE and local connection commands leave recency alone. |
| M6-04 Index and bound | [Sampling](../../src/storage/sampling.rs) uses fixed overlays of 17 and five entries, bounded partial Fisher–Yates draws, and a provisional nonce. [Planner](../../src/storage/eviction.rs) owns at most 16 victims, uses dense slots, excludes target and previous winners, and limits each check to 80 probes (160 per SET). `m6_sampling_scripted_draws_match_dense_oracle_through_sixteen_exclusions`, nonce-wrap and dense-model tests verify small and sparse populations, repeated draws and no publication on rejection. Private [index tests](../../src/storage/exclusive/tests/memory.rs) verify swap removal/rebuild and reverse positions, including empty keys. |
| M6-05 TTL and pressure | `m6d_expiration_priority_equality_and_expired_target_exclusion`, `m6d_clock_rollback_and_unavailability_use_protected_floor`, `m6d_other_shard_expired_backlog_is_not_reclaimed_on_pressure` and the sparse/high-water and model tests cover D−1/D/D+1, expired preference, lazy single time per check, exhausted local search, rollback and missing clock. Equality is live. The target stays excluded even if expired. Normal [maintenance](../../src/storage/maintenance.rs) retains 8 × 4 work and DBSIZE is exact. Rejection only leaves preparation capacity and possible clock-floor effects. |
| M6-06 Admission and preparation | Shared SET keeps its target shard across preparation, drops accounting between two complete admission checks, and checks final limits/effect size before surfacing preparation errors. `m6d_pair_and_record_bounds_reject_without_removals`, `m6d_final_plan_expands_and_failure_precedence_after_competing_commit`, `m6d_final_record_sizing_precedes_preparation_error`, `m6d_shared_preparation_failures_and_binary_ties` and `m6d_private_all_preparation_failures_leave_victims_and_sampler_unchanged` cover standalone fit, R/P/A precedence, record size, fallible reservations and overwrite preservation. Private index rebuild has injected failure coverage. The added `scratch_reservation_failure_returns_no_owner_and_preserves_pair` injects encoder scratch allocation failure after clean replay, before recovery barrier/owner publication, in format 1 and format 2 under both live policies. It checks exact pair preservation, absence of the AOF recovery barrier, lock release, and successful reopen. [Static mapping tests](../../src/command/executor/tests.rs) and [file tests](../../src/persistence/owner/tests/memory.rs) verify rejection and unchanged history; allocation boundaries are detailed below. |
| M6-07 Concurrent publication | `m6d_distinct_shard_competition_changes_final_plan_and_cancellation`, `m6d_readers_see_only_complete_composite_and_expiry_index_repairs`, `m6d_queued_renewal_and_same_shard_set_follow_composite_publication` and the accepted [adversarial expiration tests](../../src/storage/tests/adversarial/expiration.rs) use controlled polls for final admission, cancelled waiters, GET, duplicate reversed batches, expiry, maintenance, DBSIZE and same-shard SET. No suspension occurs during publication. All required shard guards precede accounting, and cancellation drops held guards. Exclusive application uses one private turn. |
| M6-08 Codec | [Versioned codec tests](../../src/persistence/tests/versioned.rs) check independent golden v1/v2 bytes, all 1–16 victim counts and invalid shapes, binary/empty keys, duplicate/target rejection, exact bulk and payload limits, wrong version, corrupt fixed fields, sequence/chain/time/marker/CRC errors, fragmented I/O and every small-fixture truncation. Discrete completion oracles check partial lengths and duplicate known keys. The [format](../../src/persistence/format.rs), [effect](../../src/persistence/effect.rs) and [prefix](../../src/persistence/prefix.rs) implementations enforce the common 2 MiB payload bound and signed offset limit. Legacy codec tests retain format 1 coverage. |
| M6-09 Historical replay | [Replay](../../src/storage/exclusive/recovery.rs) validates recorded live victims across current routing, applies explicit effects without sampling, sweeps strictly expired entries at historical pressure, and rejects semantic mismatch. `m6d_semantic_replay_model_changes_topology_policy_and_limits` covers mixed effects, 1/3/16/64 shards, changed ceilings and both policies. Other [composite tests](../../src/storage/exclusive/tests/composite.rs) cover absent/expired/equality victims, target exclusion, incomplete tail, saved floor, restart clock failure and approximate pressure. Clean EOF and a valid restart time precede resident reconciliation and private index rebuild. |
| M6-10 File and crash | [Owner](../../src/persistence/owner.rs) consumes a prepared composite after encoding and complete append. [Memory owner tests](../../src/persistence/owner/tests/memory.rs) verify exact record and marker, zero/short/uncertain writes, ENOSPC/EIO, encode/append/apply, metadata and barrier faults, stopped owner, format mismatch, and repair requiring exact evidence. `composite_tcp_crash_checkpoints_and_independent_suffix_loss` in the [crash tests](../../src/persistence/owner/tests/crash.rs) kills before append, after partial/full append, before/during/after apply, before barrier and around release/reply; all policies are exercised, with separate offline simulated acknowledged suffix loss. Recovered history contains the prior state or the whole effect, or startup refuses the tail/damage. [Repair](../../src/persistence/owner/repair.rs) and its tests bind format, exact evidence, witnesses and missing-CRC inference, preserve both originals and revalidate before truncation. No append behind a tail. |
| M6-11 Startup and security | [Configuration](../../src/config.rs), [main](../../src/main.rs), [persistent startup](../../src/server/persistent.rs) and [connection](../../src/server/connection.rs) preserve M5 validation before allocation/owner/bind, format validation and recovery before readiness. Memory override tests cover canonical/inconsistent/non-Unicode values. `invalid_memory_startup_has_no_file_effects_and_security_errors_win` and `authenticated_memory_and_persistent_sampled_lru_ordered_pipelines` in [runtime authentication tests](../../tests/server_runtime/authentication.rs) verify NOAUTH, QUIT, static memory error, real TCP binary pipelines and explicit v2 reopen with noeviction. Format mismatch preserves stale temp and original pair in owner tests. Accepted filesystem/path and corrupt replay tests remain. `pending_and_connection_commands_never_call_memory_executor`, `authentication_is_local_even_with_every_fifo_permit_occupied` and `denied_frames_do_not_observe_owner_clock_or_change_persistent_bytes` establish local isolation. |
| M6-12 Owner lifecycle | [Runtime tests](../../src/persistence/runtime/tests.rs) `composite_fifo_saturation_cancellation_and_shutdown_across_durability_policies`, `composite_acknowledgement_waits_for_always_barrier_and_everysec_drain` and `composite_stalled_barrier_watchdog_terminates_and_recovery_is_atomic` cover all 16 permits, pre/post handoff cancellation, queued observers, shutdown/drain, blocked barriers and watchdog death. [Memory owner tests](../../src/persistence/owner/tests/memory.rs) preserve everysec first-dirty deadline and independent never floor publication/failure. The crash fixtures cover lost reply and recovery after fatal stop. |
| M6-13 Integrated | Original M6F passed 406 default Rust tests after the retained intermittent failure. The corrective inventory contains all 406 names plus seven new tests. Descriptor-level red/green and bounded repetition passed. The corrected host suite passed all 413 default Rust tests and all 16 correctness campaigns and ten client configurations. Both intermittent failure observations are retained and their exact schedules remain unproven. |

## Allocation and dependency review

The M5-to-M6 Cargo.toml and Cargo.lock diff is empty. The locked Bytes
version is 1.12.2. Production source introduces no unsafe blocks, and the
existing safe nix/standard-library descriptor APIs and constant-time
authentication dependency retain the M5 boundary. No new crate or feature
selection was needed. Current locked dependency feature trees are retained
with the evidence.

`copy_payload` reserves and copies only visible bytes. In the locked Bytes
source, `From<Vec<u8>>` can allocate shared metadata when capacity differs
from length; the first clone of a promotable boxed slice calls
`shallow_clone_vec`, which allocates a Shared object. Shared clone uses a
reference-count increment. Empty bytes use the empty representation.
Active dense-index keys are promoted during prepare or rebuild, and TTL
ring keys during link preparation. Historical permanent victim handles
are prepared before application. Retained GET values can first promote
their backing on read. Fallible map/vector/key/value and effect-reference
reservations are tested separately from allocator-level abort. The new
test injects a reportable scratch provisioning error.

Live application uses reserved insert capacity and dense slots, prepared
key/value/victim handles, existing TTL links and the same removal primitive.
Codec scratch is reserved to MAX_RECORD_BYTES before the owner is returned.
The effect is sized and encoded before append. No awaited operation or
reportable allocation occurs between composite removals and target
installation. Bounds do not establish survival of allocator abort, actual
allocator metadata size or process RSS. Recovery validation and index
rebuild occur privately and reportable failures prevent readiness.

## Original M6F verification and test inventories

The initial clean-entry full suite passed all 405 tests. Following the
test-only addition, the first full run had one failure in the existing
`composite_is_one_record_and_recovers_under_both_policies` test, with
`Error::Busy` on open. The added regression passed. The failure log is
retained. The normal unspecialized retry passed all 406 tests. The source
uses nonblocking file locks and close-on-exec descriptors; transient
descriptor inheritance during parallel child spawning is a possible
explanation for the Busy result, but its specific cause was unverified.
Independent review subsequently established the Linux descriptor-lifetime
mechanism described in the corrective section. The historical failing
schedule remains unproven. No test was removed, weakened or skipped.

| Command | Original M6F result |
| --- | --- |
| `cargo fmt --all` | Passed |
| `cargo fmt --all --check` | Passed |
| `cargo check --locked --all-targets` | Passed |
| `cargo test --locked` | 406 passed, zero failed or ignored |
| `cargo test --locked --example exp002` | 23 passed |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo build --locked --release` | Passed |
| `python3 -B -m unittest discover -s tests/differential -v` | 17 passed |
| `python3 -OB -m unittest discover -s tests/differential -v` | Same 17 passed |
| `git diff --check` | Passed |

| Default suite | M6E | M6F |
| --- | ---: | ---: |
| Library | 333 | 334 |
| Executable unit | 7 | 7 |
| Runtime integration | 38 | 38 |
| TCP integration | 27 | 27 |
| Doc tests | 0 | 0 |
| **Total** | **405** | **406** |

The pre-edit `cargo test --locked -- --list` inventory and final passing
names are distinct. Set comparison shows zero removals and exactly the
scratch-reservation test added. There are 446 unique tests across default
Rust, the example and Python self-tests. Host access was used for real
loopback and ext4. The EXP-002 example invocation exercised unit tests only.

## Corrective ownership lock lifetime verification

Independent review demonstrated that an inherited close-on-exec descriptor
can retain a Linux flock after the acquiring process closes its own
descriptor. The exact historical schedule of the intermittent
`composite_is_one_record_and_recovers_under_both_policies` Busy failure at
the open helper remains unknown.

The private ownership guard is constructed only after a successful
nonblocking lock acquisition. Checked shutdown still performs required
barriers and closes the AOF and directory descriptors before explicit
unlock and checked lock-descriptor close. The guard is the last directory
field and releases during early recovery failure, fatal-owner disposal
and unwind. Journal and repair field/local ordering closes dependent file
descriptors before relinquishing their associated directory locks.
Repair keeps the primary lock across truncation, synchronization and
recovery, and releases preservation ownership after its dependent writes
and descriptor closures. A fatal owner still excludes contenders while
the handle exists. Only the acquiring process may explicitly unlock.
An inherited child disposal skips unlock, and unlock failure or abrupt
process death can retain a lock until all inherited references close.

The two descriptor regressions failed deterministically before the
production change with WouldBlock at immediate acquisition while the
clone remained open. Both passed after correction, together with the
foreign-process guard test (simulated PID mismatch). The final descriptor
group passed 20 consecutive normal-parallel invocations (60 test passes).
The four owner lifecycle tests cover both formats, all three policies
for checked close, early replay failure and unwind, fatal drop/close, and
repair drop, refused approval and successful repair. These use the
ordinary owner and repair entry points except the injected early
recovery boundary. The sandbox prevented these four tests from reaching
that boundary during initialization.

The corrective run used a copy of the exact 12-file original M6F
working tree at the same HEAD because the original repository was outside
the writable sandbox. The original repository and evidence remain intact.
The sandbox represents root-owned ancestors as UID 65534, so existing
trusted-path validation fails with UnsafePath, and socket creation is
denied with EPERM. The descriptor-level tests exercise actual ext4 flock
acquisition and the production Directory close/drop paths independently
of path traversal. Production validation was preserved.

| Command | Corrective sandbox result |
| --- | --- |
| `cargo fmt --all` | Passed |
| `cargo fmt --all --check` | Passed |
| `cargo check --locked --all-targets` | Passed |
| `cargo test --locked` | Library 260 passed, 81 failed; later targets not reached |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo build --locked --release` | Passed |
| `git diff --check` | Passed |
| `cargo test --locked -- --list` | 413 distinct names, all 406 M6F names retained |
| `cargo test --locked --no-fail-fast` | 276 passed, 137 failed across all default targets |
| `cargo test --locked --example exp002` | 17 passed, 6 failed |
| Python differential self-tests, normal and optimized | Both failed, 19 errors each |
| Ownership filter | 3 passed, 36 failed |
| Descriptor ownership filter, 20 repetitions | 60 passed, zero failed |

| Default test inventory | Original M6F | Corrective |
| --- | ---: | ---: |
| Library | 334 | 341 |
| Executable unit | 7 | 7 |
| Runtime integration | 38 | 38 |
| TCP integration | 27 | 27 |
| Doc tests | 0 | 0 |
| **Total** | **406** | **413** |

The original 406-test M6F tree was also rerun in the same sandbox with
`--no-fail-fast`: 273 passed and 133 failed. All 133 original failure
names match the corrective run. The four new lifecycle tests account
for the remaining failures, all at initialization with UnsafePath.
Every test that passed in the sandbox baseline also passed after the
correction.

The scratch-reservation regression and independent-process exclusion
test are retained. No concurrency setting, test delay, Busy retry or
locking relaxation was introduced. The default-suite failures and the
four lifecycle tests required rerunning on a supported host. The
corrective release was built using the same locked dependencies.

All 16 established compatibility campaigns were attempted against the
corrected release and matched pinned Redis reference hashes. Every
campaign failed during startup (socket EPERM for memory, UnsafePath for
persistence). The authentication fixture failed at Redis readiness.
These sandbox attempts did not establish corrected-release compatibility.
The supported-host results below supersede the blocked verification,
without discarding the sandbox failure evidence.

## Corrected supported-host verification

The reviewed corrective patch was applied to the original M6F working
tree on the Ubuntu host after checking branch, exact HEAD, empty index,
original working-tree identity, patch digest and corrected working-tree
identity. Its SHA-256 was
`dbf6dab5454036d5b9ffb85b79961d85e5d721573825eb097745a96652ab3fbb`.
All seven focused inherited-lock descriptor and lifecycle regressions
passed on the supported host.

The first corrected full-suite invocation reported 340 library tests
passed and one failure in
`composite_tcp_crash_checkpoints_and_independent_suffix_loss`.
The error was OS code 11 (WouldBlock) at `crash.rs:90:26` in the
child-output line reader, which has a five-second read timeout. This
is distinct from the previous Error::Busy on database open. The exact
child phase and cause of the timeout were not established. Three isolated
invocations with backtraces enabled passed (0.40, 0.37 and 0.39 seconds),
followed by a complete ordinary concurrent suite with no failures.
There was no change to the timeout, concurrency settings, production
code or assertions between these invocations. The initial failure log
and all subsequent logs are retained. This is an unresolved intermittent
test observation for the M7 reliability review, not proof of a production
defect, a proven scheduling cause or a guarantee against recurrence.

| Command | Corrected host result |
| --- | --- |
| `cargo fmt --all` | Passed |
| `cargo fmt --all --check` | Passed |
| `cargo check --locked --all-targets` | Passed |
| `cargo test --locked --lib inherited_lock` | 7 passed |
| Isolated composite crash regression, three invocations | 3 passed |
| `cargo test --locked` | 413 passed, zero failed or ignored on complete rerun |
| `cargo test --locked --example exp002` | 23 passed |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo build --locked --release` | Passed |
| Python differential self-tests, normal and optimized | Same 17 passed in both modes |
| `git diff --check` | Passed |

The complete suite totals 341 library, seven executable, 38 runtime
integration and 27 TCP integration tests. The corrected inventory retains
all 406 original M6F names and adds seven. Across the default suite,
example unit tests and Python self-tests there are 453 unique tests.
The focused and repeated runs do not add unique tests. The corrected
host release SHA-256 equals the corrective sandbox release digest.

The host reran all 16 Redis correctness campaigns using the corrected
release, the pinned Redis 6.0.16 reference and the original persistent
adapter: nine M2 campaigns and seven M3 campaigns, including both formats
and all three durability policies. All passed. Report reconciliation
confirmed the corrected executable SHA-256, exact semantic counts,
intentional differences, M2 generator parameters, workload/final-state
digests and clean-child counts against the original M6F results. M3
case order, request frames, rule classifications and verified flags
matched; the runners independently checked TTL observation brackets.
Raw timing and executable provenance were not required to be identical
to the original reports. All ten authentication and client configurations
also passed, with matching corrected FerriteKV and pinned Redis
executable hashes. Both original evidence manifests verified before
and after the corrected campaigns.

No benchmark, readiness rehearsal or EXP-002 primary execution ran.
The original successful compatibility record follows.

## Original Redis 6.0.16 correctness and client fixtures

The [M4 procedure](M4-ACCEPTANCE.md#redis-6016-correctness), [M5 client
fixture](../../tests/differential/redis_authentication.py) and
[existing differential runners](../../tests/differential/README.md)
used the pinned Ubuntu amd64 split packages `5:6.0.16-1ubuntu1.2`, build
`d6ed09173b889769`. Package and executable SHA-256 values matched the
accepted reference. The Redis server symlink invocation name was preserved.
The M4/M5 private persistent adapter was extended only to check the selected
format's AOF prologue and metadata magic. Each persistent child used a fresh
ext4 directory, with clean shutdown and the expected synchronized end
checked. Eviction was disabled and the approximate ceiling absent.
An invalid inherited shard selector tested runner isolation.

| Campaign | Runs | A | B | C | T | D / E | Clean child exits per run |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| M2 memory | 3 | 3164 | 10 | 2 | 0 | 0 / 0 | 8 |
| M2 format 1 AOF | 1 per policy | 3164 | 10 | 2 | 0 | 0 / 0 | 8 |
| M2 format 2 AOF | 1 per policy | 3164 | 10 | 2 | 0 | 0 / 0 | 8 |
| M3 memory | 1 | 50 | 5 | 0 | 7 | 0 / 0 | 2 |
| M3 format 1 AOF | 1 per policy | 50 | 5 | 0 | 7 | 0 / 0 | 2 |
| M3 format 2 AOF | 1 per policy | 50 | 5 | 0 | 7 | 0 / 0 | 2 |

All nine M2 reports are byte-identical and the workload and final-state
digests and final sizes (18, 10, 7) match M4. All seven M3 reports passed
the original independent TTL monotonic observation brackets. The 16
campaigns cover only the documented ordinary command subset. The
authentication fixture passed both Redis modes and all eight FerriteKV
backend/authentication combinations (memory and the three default-format
persistent policies, each with required and disabled authentication).
All ten fixture children exited cleanly. The existing Rust runtime
suite separately exercises authenticated format 2 sampled LRU.

Intentional differences retain the M4 and M5 acceptance records. Static
wire errors, SET NX, TYPE, Redis deferred-expiry DBSIZE, signed overflow,
millisecond equality and rollback boundaries retain their existing
comparison rules. Authentication remains password-only, with failed
reauthentication closing the socket and restricted metadata, authorization
precedence and framing as specified by the [security contract](../SECURITY.md).
No new client command, Redis maxmemory policy parity or performance result
is established.

## Operations

- Defaults are 16 shards, 100,000 residents, 64 MiB logical payload,
  noeviction, no approximate ceiling and format 1 when persistent.
  `FERRITE_MAX_MEMORY_BYTES` sets a canonical inclusive byte ceiling
  of at least 256, `FERRITE_EVICTION_POLICY` selects `noeviction`
  or `sampled-lru`. Sampled LRU requires the ceiling. All settings
  are immutable at startup. A = P + 256R charges physical residents,
  including expired ones. Read [memory configuration](../MEMORY.md#configuration-and-public-interfaces).
- Choose a ceiling with additional host headroom for the allocator,
  fixed and high-water allocations, snapshots, network and AOF buffers.
  Observe static `ERR storage memory limit exceeded` and
  `ERR storage eviction record limit exceeded` alongside the existing
  entry/payload errors. A pressure rejection preserves committed data;
  local victim locality and bounded search can reject even where another
  shard has eligible residents.
- For persistence use the existing private service-owned empty 0700
  directory on supported GNU/Linux ext4 and set
  `FERRITE_AOF_DIR`, `FERRITE_AOF_MODE=initialize` and
  `FERRITE_AOF_POLICY=always|everysec|never` (choose one).
  Use `FERRITE_AOF_FORMAT=2` explicitly when initializing a new
  sampled-LRU database, and again with `reopen` on every later start.
  Format 1 remains usable with noeviction. Format 2 can reopen with
  noeviction and still replays historical composite effects. Preserve
  the original format-1 database; version selection does not convert it.
- Stop cleanly, preserve the matching AOF, metadata and lock file,
  validate available disk space and the clock, and use `reopen`.
  Changing shard count (1–64) can change routing and future eviction
  decisions. Lowering limits can fail recovery at historical transitions
  even if the final state would fit, and raising limits retains the
  same historical live effects. Never reinitialize or force eviction to
  bypass a failed reopen. No serving handle is published before the
  full recovery and synchronization barrier.
- For a refused incomplete tail, follow the
  [offline review procedure](../PERSISTENCE.md#offline-repair-procedure)
  with `RepairReview::inspect_versioned` and matching format/limits.
  Stop all owners and preserve the exact pair in a separate private
  directory. A valid incomplete suffix beyond the synchronized boundary
  needs a matching candidate witness or permitted missing-CRC inference.
  Obtain explicit approval bound to the review and revalidate before
  truncation and synchronization. Reopen separately. Complete corruption,
  invalid history and synchronized-prefix loss require investigation or
  restoration of a trusted consistent backup.
- Maintain M5 credential file ownership and loopback exposure policy.
  The [security contract](../SECURITY.md) remains the operator reference.
  Actual external deployment remains unqualified.

## Evidence identity

Private directory `~/Developer/ferrite-evidence/m6f-verification.LZA62AaI/`.
It contains entry refs and exact-head CI lookups, verification scripts,
actual logs including the failed attempt, inventories, raw differential
JSON, redacted client results, dependency trees and reference hashes.
The final review patch includes the new acceptance record and the test-only
implementation patch is retained separately. Manifests can be checked
with `sha256sum -c SHA256SUMS` and `sha256sum -c FINAL-SHA256SUMS`.
The original release digest was identical before and after the test-only
change. Separate corrective evidence is retained under `corrective/`,
including red/green logs, final inventory, verification and compatibility
attempts, source patch, and the corrective manifest.

Supported-host corrective evidence is preserved separately in
`~/Developer/ferrite-evidence/m6f-corrective-host.CZO8fBRr/`.
It includes the initial failed `rust-tests.log`, passing ownership
and remaining verification logs, corrected release digest, and
`crash-diagnostic.9BT4qwUq/` with three isolated runs and the passing
full concurrent suite. Its `SHA256SUMS` was checked successfully.
The `compatibility.2bg0Dovx/` subdirectory retains all 16 raw JSON
reports, the adapter, campaign logs, authentication results, semantic
comparison log and original-manifest verification logs. Its separate
`SHA256SUMS` was also checked successfully.

| Artifact | SHA-256 |
| --- | --- |
| Original M6F release FerriteKV | `101e0308c931e06d0f6c916e6e7088ec92826af10006483ec8f6f73baf6e9d5d` |
| Corrected sandbox and supported-host release FerriteKV | `b4107ec4adbf38b35302da4bf07b4817eeaed345944658b5fd7098ee1af1793f` |
| Test-only implementation patch | `1cb9545b7d3cddf5d8e6203bed3197380c7582184ba4500a94373f2b0e9eba0c` |
| Cargo.lock | `19deea3a46a2ace17fd82f5bc0e2b78f2042fa7a19a559b6008880a5195be830` |
| Redis server symlink target | `863e4221e24830415c0e1d052a254e0bdb57a61425d9dcbd5f1b71997dfecd1a` |
| redis-cli | `3577d41f5de7ff2dfd10431c365b920d4a445b34133cfd89f810f3387f7e9542` |
| Each M2 report | `7f11e26a2a8d15770dd9acff3e84dd79fb806337083ae6d43751e5d54df1bbeb` |
| Default M3 report | `821fab1461d5a6ac22d08f4d8c907db668567b335759213f724f383bbe5aa304` |
| SHA256SUMS | `07d55831e2861b1457bd1e8187cfdd84a5a71691cd1780bd3a6d399fdc67803f` |

Hashes provide local evidence identity. The disposable authentication
fixture emits result labels and hashes only and checks child diagnostics
for generated credentials. No secret files, database files or environment
dump are retained. The raw differential captures contain the existing
synthetic correctness workloads.

## Limitations and remaining obligations

- The nominal 256-byte allowance, spare map/vector capacity, retained
  snapshots, allocator rounding/fragmentation, metadata, network,
  scratch buffers and concurrent preparation prevent a process RSS bound.
  Allocator abort and first-clone promotion remain distinct from
  reportable reservation failure.
- Local sampling is bounded in candidate probes and removals, with
  conservative rejection, hash and allocation costs, skew starvation
  and no global LRU guarantee. Recency resets after reopen. Sampling
  quality, metadata cost, RSS, skew impact and performance require
  separate authorized measurement.
- The durable sequence preserves exact effects under the supported
  process crash model. Always acknowledges after the barrier, everysec
  after application with the first-dirty deadline and healthy drain,
  and never can lose acknowledged unsynchronized suffixes. Independent
  floor publication and recovery still synchronize in all policies.
  Device power loss, hardware cache behavior and kernel stalls remain
  limitations. AOF disk growth and recovery duration require operator
  planning. No automatic migration, compaction or salvage exists.
- The deterministic descriptor-lifetime mechanism is corrected; all seven
  focused regressions, the complete host suite and corrected compatibility
  campaigns passed. The exact historical Busy schedule and the later
  child-output timeout schedule remain unproven. Finite tests and injected
  failures leave other schedules possible. Retain the failure evidence
  for M7 reliability review without weakening assertions or claiming
  elimination of flakiness. Abrupt death and unlock errors can retain
  inherited locks temporarily.
- External deployment, M7 reliability/observability, M8 research and M9
  release obligations remain separately gated. Preserve EXP-002 FAIL,
  outstanding host qualification and disabled primary execution/reporting.
  M6F independent engineering review and green CI are complete; M6
  functional acceptance does not remove these remaining obligations.
