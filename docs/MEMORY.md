# FerriteKV memory management contract

**M6A–M6F independently accepted. M6 is functionally accepted within
the defined memory management contract.**
See the [M6 acceptance record](milestones/M6-ACCEPTANCE.md). This is the
normative contract for M6B–M6F, including its acceptance matrix. The M6A entry revision retains
the accepted
[M2](milestones/M2-ACCEPTANCE.md), [M3](milestones/M3-ACCEPTANCE.md),
[M4](milestones/M4-ACCEPTANCE.md) and [M5](milestones/M5-ACCEPTANCE.md)
behavior. See [ADR-008](adr/008-memory-accounting-and-eviction.md) for the
alternatives and [roadmap](ROADMAP.md#m6-memory-management-gates) for gates.

## Baseline and implementation constraints

M6A starts on `m6/memory-management` at
`566525d571be642a6f1e7ca71b86d94208635e7c` (main merge of M5, CI #59,
344 accepted default Rust tests). The M5 functional tag identifies
`4a3c151dfcdab0a197749800f52c2138bb9acdf6`. M6A changed documentation only.
Independent architectural review and
GitHub Actions #60 passed at
`94492c768c55cdb8bba4e57ca8b5eac5a818b78c`.

M6B implements exact local and global resident accounting, the derived
charge and elastic effective ceiling checks in both storage paths.
`Store::with_memory_limit` accepts an optional inclusive ceiling for direct
library use, with a minimum configured ceiling of 256 bytes. The existing
constructors select no ceiling. The private owner
has the corresponding construction path. Recency, dense index preparation,
removal repair and private rebuild are internally exercised, with the
sampling overlay and nominal-share arithmetic originally available in the
internal test build for deterministic checks. M6D integrates these primitives
into the library storage paths. The executable defaults to format 1 and noeviction
without an approximate ceiling.

### M6B local verification

The implementation retains 344 accepted default Rust tests and adds 11
M6B tests (355 passing in total: 285 library, 7 executable unit, 36
server-runtime and 27 TCP integration tests). The new tests exercise
M6-01–04 at the primitive gate, with controlled final-admission and
cancellation polls, independent local/global reconciliation, all 64
supported shard counts, nominal arithmetic boundaries, recovery with
inactive indexing, injected preparation failures, reverse-slot repair,
logical clock carry/saturation and scripted bounded draws. All seven
repository verification commands completed successfully on the local
revision. The first sandboxed test attempt passed the new tests but was
blocked on existing loopback/socket and filesystem operations; the final
full suite passed with host access. Independent engineering review and
GitHub Actions #61 passed at
`5c884c67159668798ce7785d816d28bc6aa9f617`.

### M6D implementation

M6C was independently accepted at
`7495add9e1741dd32e35cdc42909d69732147cab` with GitHub Actions #62
and 366 default Rust tests. M6D adds validated `MemoryPolicy::noeviction`
and `MemoryPolicy::sampled_lru` construction through
`Store::with_memory_policy` and the private exclusive backend. Sampled LRU
requires a ceiling of at least 256 bytes. Legacy constructors retain their
defaults and existing exact limit checks.

The shared planner uses checked wide provisional projections and the
fixed-size sparse sampling overlay. It owns at most sixteen normalized
victim handles per plan. It checks the canonical effect size with the same
codec arithmetic used by format 2. The first plan is discarded before
fallible target preparation. The final plan is recomputed while the
destination shard and accounting are protected. Only its nonce is published
on success. A rejected or cancelled SET may advance the effective clock
floor, reserve spare capacity or promote shared backing during preparation.
Committed residents, deadlines, index positions, recency and sampler
nonce are preserved. Independent clock observations and maintenance can
still advance time or reclaim expired residents.

Private composite preparation freezes the final decision time, owns all
victim handles, reserves the target resources and the exact live-victim
reference-list capacity before returning. The canonical effect can be
borrowed once from the prepared object and its reserved reference list.
Its consuming application uses the common removal, expiration, dense-index
and target installation primitives without additional fallible work.
The legacy format-1 prepared interfaces remain available to the owner.

Read-only `validate_replay_versioned` explicitly selects the format and
memory policy. Historical replay prepares recorded victims across their
current shards and leaves sampling indexes disabled throughout the scan.
Capacity failure triggers a sweep at the record time and a fresh admission
decision. After clean EOF, recovery applies the saved floor and restart
clock, reconciles counters, filters expired residents and privately rebuilds
the required indexes with reset recency. No recovery state escapes on
failure. M6E owns file initialization, reopen, append, repair and runtime
startup integration.

### M6D local verification

The accepted branch and HEAD, the live upstream and the four M2–M5
functional tags were verified. The 366 M6C test names are all retained.
M6D adds 23 deterministic library tests, for 389 passing default Rust
tests (319 library, 7 executable unit, 36 server-runtime and 27 TCP
integration). Coverage extends M6-01–07 and M6-09 through:

- Independent dense-array and resident-map comparisons, exact accounting,
  all 64 shard counts, pressure from each ceiling, local starvation,
  sparse capacity, target exclusion, recency ties and snapshot lifetime.
- Scripted draws with nonce wrap, 80 inspections per check and 160 across
  both checks, sixteen removals, conservative exhaustion and record-size
  rejection. Controlled clocks verify equality, expired preference,
  rollback, unavailable time and the lazy sample bound.
- Injected map, index, key, value and handle preparation failures,
  canonical-reference reservation failures, private index rebuild failure,
  and changed final admission and sizing after distinct-shard competition.
  Controlled polls exercise cancellation, readers, deletion, expiry
  renewal, maintenance and a queued SET around composite publication.
- Canonical private effects, frozen time, mixed legacy and composite
  replay against a sequential resident model, changed shard routing,
  both live policies, changed ceilings, missing/expired victims, saved
  floor, restart clock failure and incomplete-tail rejection.

All seven repository verification commands completed successfully locally
(`cargo fmt --all`, `cargo fmt --all --check`,
`cargo check --locked --all-targets`, `cargo test --locked`,
`cargo clippy --locked --all-targets -- -D warnings`,
`cargo build --locked --release`, and `git diff --check`).
The full Rust suite used host access for loopback and persistence fixtures.
M6D passed independent engineering review at
`29641061e51050d02022a0b3cd324efe4707943a` with
[GitHub Actions #63](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50606009912). No benchmarks,
readiness rehearsals or EXP-002 qualification were performed.

### M6E implementation

Startup validates the memory ceiling, eviction policy and AOF format after
M5 security preflight. The default constructors remain compatible.
`FileOwner::open_versioned` and `RepairReview::inspect_versioned` accept
`ReplayOptions` with explicit format, limits, shards and memory policy.
Directory metadata operations retain the selected format throughout the
owner lifetime. Reopen validates the matching pair before stale temporary
cleanup. Format 2 SET uses the single-use prepared composite; its encoded
effect and legacy DEL and PEXPIREAT share the existing append, application
and durability sequence. Repair binds approval to the selected format,
preserves both original files and validates the candidate at historical
time before revalidating and truncating. The existing supervised FIFO,
watchdogs and authentication gate continue to drive the owner.

### M6E local verification

The starting revision, branch, clean index and worktree, live upstream,
M2–M5 annotated tag objects and peeled commits, their ancestry, and the
successful M6D CI run were verified before editing. All 389 accepted test
names are retained. Sixteen tests extend the suite to 405 passing default
Rust tests (333 library, 7 executable unit, 38 server-runtime and 27 TCP
integration). They exercise:

- M6-10: exact composite record bytes and effects, reopen under both live
  policies, real files and short/zero/uncertain writes, ENOSPC and EIO,
  metadata and barrier fault injection, SIGKILL before append, during
  partial append, before and during application, after application and
  across synchronization and reply boundaries. Offline suffix-loss copies
  separate simulated unsynchronized loss from process termination.
  Version-bound repair verifies exact preservation, candidate witnesses,
  missing-CRC inference and rejection of invalid history and wrong format.
- M6-11: canonical and non-Unicode override validation, configuration
  consistency, security precedence, absent/default compatibility,
  mismatched format before bind or temporary-file cleanup, authenticated
  loopback pipelines on both backends, static memory rejection and
  recovery with noeviction after persistent sampled LRU.
- M6-12: all sixteen FIFO slots under a paused composite, cancellation on
  both sides of handoff, ordered reads of victims and target, shutdown
  drain, held synchronization barriers, acknowledgement timing,
  everysec first-dirty deadline, never clock-floor publication and failure,
  and forced watchdog termination during a composite barrier.

All seven repository commands completed successfully locally
(`cargo fmt --all`, `cargo fmt --all --check`,
`cargo check --locked --all-targets`, `cargo test --locked`,
`cargo clippy --locked --all-targets -- -D warnings`,
`cargo build --locked --release` and `git diff --check`).
The final suite used authorized host access for the existing real-loopback
and ext4 fixtures. M6E passed independent engineering review at
`aeb769ec59278b8b4e3106344f68f60e3f29075d` and
[GitHub Actions #64](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50622201164).
Device power-loss behavior, external deployment and EXP-002 host
qualification remain unverified.

### M6F integrated verification

The [M6 acceptance record](milestones/M6-ACCEPTANCE.md) reconciles M6-01–13,
retains the 405 accepted default Rust test names, adds one test-only
encoder scratch reservation failure regression and seven ownership-lock
lifecycle regressions. A reviewed corrective ownership guard explicitly
releases the lock after dependent descriptor closure. The corrected host
suite passes 413 default Rust tests. All 16 Redis 6.0.16 ordinary-command
and expiration correctness campaigns and ten authentication/client
configurations pass against the corrected release. Eviction is disabled
for the differential campaigns in memory and with both AOF formats under
every durability policy. The acceptance record preserves both intermittent
failure observations and the unresolved exact schedules. M6F passed independent
engineering review and [CI #65](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50627831826) at
`89883ad1078beccf5d47a49a334bb5b6cb4e186d`.

| Source boundary | Consequence for M6 |
| --- | --- |
| [`Store`, `ShardState`, `Accounting`](../src/storage/mod.rs) | One randomized routing seed, 1–64 Tokio-mutex shards, global R/P/V under accounting. SET holds one shard across two checks and fallible reservation. GET holds only its shard. Extend common accounting and preparation, preserve lock order and fresh global check. |
| [Expiration](../src/storage/expiration.rs), [clock](../src/storage/clock.rs), [maintenance](../src/storage/maintenance.rs) | A circular volatile-key ring, D = T live, a nondecreasing clock floor, physical reclamation through `remove_charged`, bounded 8 × 4 maintenance. Maintain the additional index through every removal and keep the expiry cursor independent. |
| [`Exclusive`, `Prepared`](../src/storage/exclusive.rs), [composite](../src/storage/exclusive/composite.rs) | Private Store and mutable borrow across append. M6D adds a consuming prepared composite with owned victim handles and canonical effect preparation. The format-1 owner path continues through `Prepared`. |
| [Effect](../src/persistence/effect.rs), [format](../src/persistence/format.rs), [prefix](../src/persistence/prefix.rs) | M6C versions the closed effect grammar, framing and structural scanner, including partial headers and encoder scratch. Both formats retain the 2 MiB payload, 1 MiB bulk and CRC chain. |
| [Semantic replay](../src/storage/exclusive/recovery.rs), [replay reader](../src/persistence/replay.rs) | Reuses preparation and compares canonical effects, sweeps at historical T on pressure, reconciles on clean EOF. Recorded eviction uses the dedicated private transition independent of live policy and routing. |
| [Owner](../src/persistence/owner.rs), [file operations](../src/persistence/owner/files.rs), [offline repair](../src/persistence/owner/repair.rs) | `Journal::commit` encodes, publishes floor, appends, applies, then releases per policy. Format identity must reach initialization, metadata updates, validation and authorized repair. A complete candidate payload in a partial tail also receives semantic validation in repair. |
| [Runtime](../src/persistence/runtime.rs), [config](../src/config.rs), [main](../src/main.rs), [persistent startup](../src/server/persistent.rs), [executor](../src/command/executor.rs) | Security preflight precedes store/queue/owner allocation and file effects; FIFO has 16 total permits. Static storage rejections are mapped in both executors. Add explicit opt-in without exposing new commands, changing metadata replies or admitting unauthorized work. |

## Accounting model

Keep exact physical resident count R, logical payload P = sum of key and
value lengths, and volatile resident count V. Maintain the same tuple per
shard (the existing local V remains its authoritative volatile length).
Global R/P/V equal the sum of local tuples at every published transition.
A dead but unreclaimed resident still contributes fully. Live DBSIZE retains
its exact existing semantics. Time, recency and deadline renewal alone
change no charge. Every entry, even an empty key/value pair, has a charge.

Define the approximate resident byte charge A using fixed, portable nominal
weights for v1 of this accounting model. For each resident charge
`key.len() + value.len() + 256`; hence `A_i = P_i + 256 * R_i` and
`A = sum(A_i) = P + 256 * R`. The 256-byte allowance is a design estimate
with 128 bytes for the map's occupied key/value handles, inline entry and
shared backing control metadata, 64 bytes for the inline deadline and
expiration links, and 64 bytes for recency stamp, index slot and one dense
index key handle. Charge the full allowance for permanent and volatile
entries, even when eviction indexing is disabled. The weights are nominal,
not Rust layout assertions, allocator measurements or a hard upper bound.
This avoids increasing the charge on EXPIRE and changing accounting when
switching policy or platform. Revise weights only via a reviewed contract
and configuration compatibility decision. Derive A from R/P, avoiding a
second independently mutable byte count. Use checked wide arithmetic
(`u128` on supported 32/64-bit targets) for multiplication, addition, budget
comparisons and conversions, including when legacy usize limits are large.
Never narrow, wrap or silently saturate a charge. Continue checking exact
R/P with their existing checked usize arithmetic and precedence.

Included payload is counted once per committed version. A replacement
retains the key, removes its old value charge and adds the new value charge,
clearing the old deadline on success. Shared key handles in both indexes
retain the same normalized key backing, without charging its bytes again.
Removal releases all three resident counters and the derived charge once.
Reconcile from actual map entries and both indexes in tests and private
recovery; no foreground map-wide reconciliation or scan.

Excluded from A are fixed store/shard/sampler state, spare map buckets and
index vector capacity (including high-water storage after deletion or failed
reservation), allocation rounding, allocator bookkeeping and fragmentation,
retained GET snapshots and response buffers, decoder inputs, outgoing bytes,
thread/task stacks, network and OS memory, AOF buffers and file cache, and
all provisional allocations for preparation. A removed version's bytes may
remain alive in a snapshot or an allocator arena. A budget constrains the
nominal committed resident charge, with no RSS enforcement, allocator
reservation guarantee or guarantee that evicting a key returns RAM to the OS.

Example: a 3-byte key and 9-byte value charge 268 bytes. Adding or renewing
a deadline changes V but leaves A = 268. Overwriting with 2 bytes makes
P = 5 and A = 261, with V = 0. Removing it makes R/P/V/A all zero even
if a previously returned 9-byte snapshot is retained. The default hard
limits imply A <= 67,108,864 + 256 × 100,000 = 92,708,864 nominal bytes.
The existing [separate preparation bounds](SECURITY.md#library-commands-and-storage)
remain applicable. M6 adds at most one fixed-size candidate plan per held
shard and one owner plan in AOF mode. Account for retained vector capacity
and transient reallocation separately when measuring overhead in M8.

## Budget and skew policy

Keep the exact global entry and payload ceilings as independent inclusive
hard limits. Add an optional inclusive global ceiling B on A. Use **elastic
per-shard budgets with local pressure handling**. For S shards, assign
nominal shares `q_i = B / S + (i < B % S ? 1 : 0)` using integer division
and zero-based indices. They sum to B for every S from 1 through 64,
including nonpowers of two. The arithmetic also distributes B < S, but
such a configuration is rejected by the minimum B below. A shard may use
any unused share:
its effective byte budget in a locked state is
`B_i = B - sum(A_j for j != i)` or equivalently `A_i + (B - A)`.
Overage above q_i is funded by the sum of unused shares and is never a
separate reservation. No stranded remainder, reserved empty-shard quota,
transfer ledger or new lock. The sum of overages above nominal shares
can never exceed the sum of unused shares. Each target shard checks its
projected A_i against B_i under the existing accounting lock, which is
equivalent to the global A check. R/P remain shared, with no per-shard quotas.
When B is absent, A is still calculable and there is no approximate byte
admission check or share. B and the existing ceilings apply to the whole
store, regardless of S. Reject configuration with B < 256 since no entry
could ever fit. For example B=1000, S=3 gives shares 334,333,333; with
A=(700,260,0), free = 40 and effective budgets = (740,300,40). A 256-byte
new resident in shard 2 requires pressure relief but cannot evict from
shard 0 or 1. With B=257 and S=64, shares are 5, then 63 shares of 4, yet
one empty entry can be admitted on any shard.

Admit without evicting whenever the three global ceilings allow the SET.
On pressure, only the destination shard supplies victims, even if it is
below its nominal share. Do not acquire other shards for capacity transfers
or scan for global cold keys. If a destination has no eligible local
victims, or bounded sampling cannot find sufficient relief, reject. A hot
shard can consume idle capacity and a cold/empty shard can subsequently be
starved; this is a deliberate locality trade-off. No automatic redistribution
of residents. This gives a meaningful shared budget under skew and avoids
recovery failure caused solely by changed randomized routing or shard count.
Replay checks the summed charges, not nominal shares or past shard identity.
No global recency order is implied. See ADR-008 for hard-quota and global
victim alternatives.

## Access recency and candidate index

Enable sampling metadata only for sampled LRU. Use the existing shard
mutex for all recency updates. Each shard has a logical stamp consisting
of two u64 words (era, tick), initially (0,0). Advance tick on a touch,
carry into era at tick exhaustion, compare stamps lexicographically, and
store the resulting stamp in the resident. At exhaustion of both words
saturate the shard clock and assign the maximum stamp to subsequent touches.
Older stamps remain older, and equal stamps tie by ascending unsigned
lexicographic key bytes (shorter prefix first). This deliberately degrades
recency discrimination only at full 128-bit exhaustion, with no wrap,
renumbering, global atomic increment, clock sample or foreground scan.
Successful GET (including empty values), live TTL, each live EXISTS argument
(including duplicates), successful SET and successful live positive EXPIRE
touch the key. GET clones the immutable snapshot under the same guard.
Missing/expired observations, DBSIZE, deletion, maintenance, failed expiry,
rejected/cancelled SET and local/auth/metadata commands do not touch a key.
A read executed but losing its reply has already touched. A SET overwrite,
even of the same bytes or an expired resident, touches once upon application.
Replay ignores recency; at publication initialize all surviving stamps and
shard clocks to zero. The first new touch is strictly newer than untouched
recovered entries. Future eviction choices may differ after restart.

Use one dense `Vec<Bytes>` of normalized resident key handles per enabled
shard, with a slot index in each entry. Exactly one vector slot per resident
and reverse lookup from slot to map entry; no vacant slots or tombstones.
Insertion reserves both map and vector capacity before publication and
prepares shared backing for every needed handle. Overwrite preserves slot.
Removal uses swap-remove and fixes the moved resident's slot under the same
lock. Read sampling uses indexed access, never `HashMap::iter`, `nth`,
capacity scans, or retry-until-unique loops. Map growth may rehash and key
hashing/collisions still have costs independent of the sampling probe bound.
Every DEL, EXPIRE removal, maintenance sweep, composite SET and replay uses
the common removal/index repair primitives. Build the index privately at
recovery with fallible reservation, verify bijection including moved/last
slots, and discard it on error. No retained key bytes beyond shared backing.

## Admission and bounded sampling

Freeze **five candidates per round**, **sixteen removal rounds per SET
check**, and the existing maximum AOF payload of 2 MiB. These are reviewed
engineering bounds, not measured optimal values. Only SET initiates
capacity eviction. EXPIRE needs no additional resident charge. Disabled
policy uses the existing no-reclamation admission path, adding only the
configured approximate ceiling check if present.

1. Validate command, binary key/value, configured limits and (for durable
   or sampled-LRU SET) plain canonical SET length before planning. A
   sampled-LRU library SET must fit the existing format bulk and canonical
   SET payload bounds, including when no eviction is needed. Other legacy
   library calls retain their accepted bounds. In sampled-LRU mode reject a
   pair that could not fit an empty store at any of the three ceilings, in
   entry, payload, approximate order, before attempting relief. Noeviction
   skips this preliminary pair test and retains the existing admission
   precedence (with A tested after R/P when configured). Use physical target presence
   and subtract the old value charge on overwrite. Exclude the destination
   key from all victim sets, even if expired.
2. With target shard and accounting held, derive the tentative post-SET
   tuple in checked wide arithmetic before narrowing to the committed
   representation. This permits a plan to relieve even a provisional
   R/P overflow, while final committed R/P must fit usize and their ceilings.
   For noeviction retain the legacy overflow rejection. If it fits, plan
   no victims and take no new time sample. If it exceeds any ceiling and sampled LRU is enabled, plan relief in that shard
   as below. On a failed initial check reject immediately. No map, slot,
   recency, expiry ring, sampler state or accounting edit has occurred.
3. Hold the target shard, release accounting, fallibly reserve insertion
   space in the actual map and dense vector (one extra slot even if
   removals would free space), copy normalized key/value or replacement
   value, and prepare key sharing. Bounded victim plan scratch has fixed
   capacity for 16 handles and the index overlays below. First promotion
   of `Bytes` backing may allocate (locked bytes version); ensure all
   candidate keys are already shared at insertion or private rebuild and
   prepare any new target sharing before application. Preserve the M4
   distinction between reportable reservation failure and allocator abort.
4. Reacquire accounting and repeat the entire decision with fresh totals,
   including on reportable preparation failure. The target shard has not
   changed; other shards may have consumed or freed capacity. Recompute
   victims and charge releases from scratch, with a fresh single lazy
   effective time for this check if needed. Limit/plan rejection wins over
   reservation error; success at admission still requires successful
   preparation. In AOF mode private exclusive access replaces guards and
   the owner repeats the check before freezing its exact effect. Never
   spend another uncommitted plan's anticipated frees.
5. With a valid final plan and all resources reserved, remove its distinct
   residents sequentially, repairing both indexes and subtracting actual
   R/P/V charges. Install the permanent target, clearing any old deadline
   exactly once. Touch target, commit sampler state, then publish local and
   global R/P/V together. In-memory application has no await, new sample,
   re-admission or fallible allocation. In AOF mode application is owed only
   after the single composite append; see [durable transition](#durable-transition).

For each pressure check use a virtual dense array of candidate slots. Exclude
the target (if resident) and each selected removal by virtual swap-remove
using a fixed-size sparse overlay (at most 17 exclusions). Each round
draws min(5, remaining) distinct indices by partial Fisher–Yates on that
virtual array, using at most five additional temporary slot mappings.
Track the pre-draw virtual position for each sampled member so the
winning member can be excluded from the persistent virtual array without
search. Reset the temporary draw overlay between rounds, retaining removal
exclusions. Draw each index by hashing a shard-local draw nonce with a
separately seeded shard-local `RandomState` and reducing modulo the current
virtual length. Advance the nonce with explicit wrapping; a repeat stream
after full u64 wrap is permitted. Start from the committed nonce, keep
provisional nonce local to the plan, publish only on success. Modulo bias
and correlations are acceptable for approximate sampling. Inject a
scripted draw source in tests, without changing production routing. No
rejection sampling, unbounded random retry or shuffle of the resident vector.

Inspect at most five map residents per round. Observe effective time once
lazily if any inspected candidate has a deadline, using M3 `now_or_floor`
(and equality live). Prefer an expired candidate in the sample over every
live candidate, then the oldest stamp with the binary tie rule within the
chosen liveness class. Stage its removal, deduct charges, and stop as soon as all ceilings fit. Each
selection is distinct and from the current resident set. End after 16
staged removals or exhaustion, even if more capacity might be reclaimed.
At most 80 candidate examinations per check, 160 across two checks, and
16 resident removals total per accepted SET, including expired ones. This
bounds indexed candidate inspection and scratch independently of map
capacity and TTL backlog. It does not bound hashing, rehash, copying,
collision paths, or time waiting for locks. The existing maintenance driver
continues independently, with unchanged 8 × 4 limits. No separate eviction
worker, stale-key cleanup queue or eager reclamation on a rejected write.

Before accepting the plan, ensure the live victim list plus SET fits the
format-2 effect bounds even for memory mode. A plan that fits storage but
exceeds the effect bound is rejected as a whole, without a second search
or splitting the record. If the bounded plan cannot fit storage, return
the first unsatisfied ceiling in entry, payload, approximate order, based
on hypothetical releases from the selected candidates. Return static
`ERR storage memory limit exceeded` for approximate pressure and
`ERR storage eviction record limit exceeded` for unrepresentable
sampled-LRU effects (including its direct library SET size check).
Map these expected sizing and capacity failures through explicit static
storage rejection variants in both executors (including the owner), since
the accepted persistent executor treats unexpected format-argument errors
as fatal. Existing errors retain their precedence and wording where applicable.
Map invariant failures after decision are fatal rather than client limit
errors. No victim, including an expired sampled resident, disappears for a
normally rejected write. Time advancement and spare backing/capacity are
allowed side effects as in M3/M4; an advanced floor can make a deadline
logically expire, and independently scheduled maintenance can still remove
expired keys. No recency or sampler state change on rejection.

The shared lock order remains ascending distinct shard indices then
accounting. GET/TTL/EXISTS use only required shard locks; DBSIZE keeps
both existing paths. No accounting holder waits for any shard. A future
cancelled while waiting for accounting drops all guards and provisional
buffers, leaving committed entries, index, charges and recency intact.
Logical publication cannot be cancelled halfway. Immutable snapshots may
outlive any removal. No synchronous storage lock across asynchronous I/O.

## Durable transition

The [M4 future-eviction obligation](PERSISTENCE.md#future-eviction) requires
one accepted effect for live eviction plus its dependent SET. Use format 2
below. A pressure plan records the exact **live** victims (distinct keys,
in planned removal order after filtering expired residents) and target/value
in one `EVICTSET` effect. Expired-resident reclamation is a separate
physical action proved by D < T and may remain unlogged under M4's time
contract. If only expired residents are reclaimed, emit ordinary SET.
Never omit a victim live at the protected decision time, including D = T.
Ordinary SET still emits one record even if identical. Do not encode a
standalone eviction or a series of DELs followed by SET.

In the private exclusive path prepare the complete edit with stable owned
handles for live and expired victims, target, prepared bytes, all slot/ring
repairs, checked final charges, and frozen effective time T. The effect
borrows stable keys or owns shared handles, never map buckets or a
self-referential borrow. Keep transient storage bounded by the 16 victims,
one prepared SET and the existing record buffer. Complete all reportable
allocation, effect sizing, sequence, offset and encoding checks before
append; reserve encoder capacity before service. Unexpected errors after
preparation are fatal per M4. The owner publishes any advanced clock floor
before appending, including on rejected turns before releasing the rejection.
No owner guard across I/O. All turns, including reads and expiry maintenance,
remain serialized until the edit is applied; no observer sees just removals.
No new clock sample during application, even if a victim's deadline passes
in I/O. A successful timed pressure SET uses its final protected decision
time conditional on acceptance, with publication of the whole edit.

Preserve M4 acceptance at complete append, then apply exactly once, then
release success after the selected durability requirement. A dropped client
before FIFO insertion cancels, after insertion the owner owes its normal
turn (including rejection or application). A failed or ambiguous append,
application interruption, floor or barrier error stops service and withholds
success without a normal rejection or rollback. A complete surviving record
recovers all its live victims and target together. An absent record leaves
the prior logical prefix subject to the saved clock floor. A partial or
corrupt record follows the existing stop/repair rules. Under `always`,
require application and successful AOF+metadata barrier before success;
under `everysec`, release after append and application, keeping the existing
first-dirty-append timer and healthy final-drain barrier; under `never`,
release after append and application
without scheduled or shutdown AOF barrier. All policies retain durable
clock-floor publication and initialization/recovery barriers. Loss of an
unsynchronized composite record may restore still-live victims and lose its
SET together. Media failure, corruption and uncertain client receipt remain
within the [M4 failure matrix](PERSISTENCE.md#failure-state-matrix).

## Format 2 and recovery

### Version selection and framing

M6C implements explicit structural format selection in the library through
`Format::V1` and `Format::V2`, `VersionedEffect`, `VersionedRecord`,
version-aware framing methods and `validate_prefix_versioned`. The shared
scanner checks the selected magic at every boundary. The existing
format-1 effect variants and public APIs remain available. Composite
effects use bounded borrowed arguments and the exact-size grammar proof
below. M6D adds explicit version-aware semantic replay and private composite
application. M6E integrates explicit version selection in initialization,
reopen, append, metadata publication, synchronization and repair.

M6C local verification retains every one of the 355 accepted M6B test
names and adds 11 deterministic library tests (366 total: 296 library,
7 executable unit, 36 server-runtime and 27 TCP integration). The M6-08
cases exercise independent frozen bytes for both formats, all composite
arities, binary and empty keys, exact size and offset bounds, malformed
effects with valid CRCs, mixed versions, fragmented I/O, synchronized
markers and every cut in representative records. Independent discrete
wire-length and bounded byte-completion oracles check partial payload
feasibility. All seven repository verification commands passed locally,
with host access for the full loopback and ext4 persistence suite.
Independent engineering review and GitHub Actions #62 passed at
`7495add9e1741dd32e35cdc42909d69732147cab`.

Format 1 remains byte-for-byte compatible and disallows composite effects.
Format 2 uses the M4 binary framing, offsets, field sizes, big endian
integers, CRC-32C algorithm and covered ranges with these magic changes:
`FKA2` (24-byte prologue), `FKM2` (52-byte metadata), `FKR2` (32-byte
record header). The prologue CRC seeds the chain. All three magics must
match the selected format throughout the pair, including metadata
replacement and recovery. No mixed record versions. Same 4-byte record
trailer, 1 <= N <= 2,097,152 and record <= 2,097,188 bytes. Retain minimum 19
payload bytes for metadata feasibility (ordinary DEL of empty key), exact
sequence, predecessor and synchronized prefix checks, nondecreasing T
bounded by saved floor, offset <= i64::MAX. Validate header CRC before
allocating according to N. Preserve the M4 canonical RESP rules and the
three legacy effects within format 2 unchanged. Only one additional shape:

| Canonical RESP2 elements | Bounds and meaning |
| --- | --- |
| `EVICTSET victim [victim ...] key value` | 1–16 victims, 4–19 elements total including opcode. Every victim and target key mutually distinct by binary equality; value unconstrained by distinctness. Every bulk <= 1,048,576 bytes. Remove listed victims then unconditionally install target as permanent. |

The final two elements are always target and value; all preceding elements
following opcode are victims. No count bulk, nested array, flags, expiration,
additional commands or trailing bytes. `EVICTSET` is internal and never
parsed by the client dispatcher. Example payload for victim `a`, target
`b`, value `c` is `*4\r\n$8\r\nEVICTSET\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n`
(39 bytes, 75-byte complete record). Empty victim or target is valid once,
empty value independently valid. Use exact canonical wire length from the
bounded key references, including all bulk headers and array count. Even
with 16 victims within bulk limits, the combined payload can exceed N's
ceiling and must reject prior to append. No raw input or keys in diagnostics.

Require explicit format selection at initialization and reopen via the
settings below; omitted selector means format 1. A v1 pair can reopen with
noeviction including an optional approximate ceiling. A v2 pair can reopen
with either policy and must replay composite effects even in noeviction
mode. Configuring sampled LRU with persistence requires explicit format 2.
A mismatch or unknown version refuses service before modifying AOF,
installed metadata or stale temporaries (existing M4 lock ownership still
required to inspect the pair). No implicit upgrade, mixed suffix, downgrade,
reinitialization, export/import or migration in M6. Existing users who need
format 2 must provision a new empty directory explicitly, preserving their
original database. Migration preserving existing history/data requires a
separate design and authorization. Older software must reject FKA2/FKM2.
Keep legacy public format-1 construction and validation functions as wrappers;
prefer additive version-aware effect/framing types over changing public
format-1 structs or exhaustive effect matching. Add explicit version-aware
paths for v2 initialization, validation, replay, file owner and repair, with checked format identity in the repair approval
and preserved original pair. No automatic format guessing on reopen.

### Semantic replay and incomplete tails

Replay each complete record at its own T with the same R/P/A ceilings as
configured for recovery, independently of live eviction mode. For both
versions, regular SET uses the M4 replay path with all admission checks,
including A if configured; if pressure arises, sweep only volatile entries
proven dead at T before retrying. For EVICTSET, first validate all distinct
victims exist and are live at T, across whatever shards they now route to.
Verify target exclusion and exact decoded grammar even with valid CRCs.
Prepare their precise releases and the dependent target insert/overwrite
in a single private transition. On pressure after projected releases,
sweep dead residents at T, recompute target residency and prepare again;
no live resampling, no rechecking runtime quota shares, no recency or random
state dependence and no requirement that the original pressure still exist.
Treat a missing or expired live victim as invalid history, even if replay
could otherwise fit. Unlogged expired residents can remain until needed
for capacity. They cannot become live again or change any recorded victim's
liveness at T. All checked final charges must fit before allocating and
publishing the transition. Failure discards the entire private store. Use
bounded references for each composite record and no history-wide victim
ledger. Sweep work may be proportional to volatile residency during private
recovery as in M4, never on foreground eviction. Lower configured limits
may prevent reopening if any historical transition exceeds them after
proven expiration and recorded victim releases, even if the final state
would fit. Increasing limits may retain more historical dead residents
until final expiry filtering; live history remains identical.

During historical replay leave the sampling index disabled, regardless of
configured serving policy. Rebuild it from final residents before enabling
serving; common map/TTL removal must support this private no-index phase.
A clean scan is required before applying the saved floor and fresh valid
restart time, discarding only D < effective time, reconciling all charges,
rebuilding both indexes as appropriate for configured policy, verifying
routing, bounds and bijections and resetting recency. Publish the recovery
barrier before binding. Reopening with any supported shard count or new hash
seed and the same limits must reproduce the same logical state for the same
surviving history and effective time. Replay can fail on allocation or clock
failure before bind. No eviction on startup to make a database fit.

Thread format identity through header/metadata validation, offset checks,
CRC and prefix inspection. For v2 extend the M4 partial-payload validator
with the 16 new possible shapes. Require canonical fixed prefix and decimal
lengths, exact declared payload length feasibility and all available bulk
terminators. Track completed key arguments (victims and target) separately
from the final value, permit at most one empty key, reject a fully known
duplicate key even if its terminator is incomplete. Check each partial
bulk length against feasible remaining wire-size intervals for distinct keys
and the final unrestricted value, including the digit-width gaps for a
single remaining bulk. With multiple free bulks the summed ranges overlap;
one-byte keys offer 256 choices, exceeding the 17 distinct-key maximum.
For the new shape, write `w(n) = n + digits(n) + 5` for a bulk's wire
length, `w(0) = 6` and `w(1) = 7`. After a key argument, if k free key
arguments and the final value remain, the minimum suffix size is
`7*k + 6 - (k > 0 and no empty key used ? 1 : 0)` and the maximum is
`(k+1)*w(1,048,576)`. With k >= 1 the summed length interval is continuous
because adjacent digit bands overlap after adding the free value bulk.
With k = 0, use the seven exact decimal-width intervals for the value.
After the final value the required suffix length is zero.
For the current partial header, intersect its possible decimal widths,
key-distinctness constraints and data length with those suffix ranges.
A known duplicate key fails, and a proper partial key with at least one
unknown byte has at least 256 completions before distinctness filtering.
Use bounded references to check completed arguments with at most 17 keys.
Require a possible completion of exactly N bytes. For partial header check
available format magic, next sequence, T range, possible N for the chosen
version, predecessor and available CRC bytes. For full payload with partial
trailer check all available CRC bytes. Verify full semantic history for
complete records. Offline repair requires a complete candidate witness
that extends the observed tail byte-for-byte, or may reconstruct only a
missing checksum suffix from a complete payload and header. Validate the
full candidate structurally and semantically at its T without committing
it to the repaired prefix. A partial payload without a witness is
insufficient for repair. Reject impossible prefixes, malformed complete records, CRC-valid invalid history, unknown or mixed
versions, I/O errors and shortfall in the synchronized prefix. Never scan
forward for another magic. A structurally possible incomplete tail must
start at or after the verified synchronized end and still refuses ordinary
startup. Apply the [M4 offline repair procedure](PERSISTENCE.md#offline-repair-procedure)
only with explicit approval binding exact format, database ID, validated
prefix and unchanged observed tail, original pair preserved and exclusive
ownership. Revalidate then truncate only the approved partial record,
synchronize and run full recovery. Never truncate a malformed complete
record or silently convert a pair. No AOF compaction or rotation.

## Configuration and public interfaces

Immutable startup settings (read once, no runtime CONFIG writes).

| Setting | Absent/default | Valid explicit values |
| --- | --- | --- |
| `FERRITE_MAX_MEMORY_BYTES` | No approximate ceiling | Canonical positive ASCII decimal integer in 256..=usize::MAX, bytes. No signs, whitespace, leading zeros, suffixes, empty or non-Unicode input. |
| `FERRITE_EVICTION_POLICY` | `noeviction` | Exactly `noeviction` or `sampled-lru`. Sampled LRU requires B present. |
| `FERRITE_AOF_FORMAT` | `1` when AOF configured | Exactly `1` or `2`, only with all existing AOF settings present. Sampled LRU + AOF requires explicit `2` for initialize and reopen. |

Neither R/P defaults (100,000 and 64 MiB) nor shard count default (16)
change. Keep existing library `StorageLimits`, `Store::new`,
`Store::with_shard_count`, `ServerConfig` and format-1 owner/codec signatures
where possible. Recommend separate validated memory settings and additive
constructors/startup entry points instead of adding required public struct
fields or changing legacy callers' behavior. Existing public constructors
choose noeviction with no approximate ceiling; explicit ceiling with
noeviction preserves rejection and TTL semantics, adding a third limit.
Use shared validated settings for both backends and reject invalid or
inconsistent combinations with static configuration errors before any store,
queue, owner, AOF lock/file allocation or bind. Preserve existing bind,
shard and AOF triplet parsing precedence; complete M5 credential loading and
endpoint policy validation before validating new settings. No new override
can mask an invalid security policy or bypass the authenticated entry path.
For direct library calls validate options before allocation and preserve
legacy loopback restrictions; the owner receives only storage/AOF settings.
Shutdown still wins readiness races. Do not extend INFO, COMMAND, CONFIG
GET or expose a client EVICTSET. New static errors fit the existing response
limit, never include keys, values, paths or environment values. Add internal
reconciliation and test inspection, with operational metrics deferred to
separate reviewed scope. No exact compatibility claim with Redis maxmemory.

## Deterministic acceptance matrix

All implementation gates retain the accepted tests and repository checks.
Use independent flat resident/expiry/accounting and effect-history oracles,
scripted clocks and draws, controlled polls/barriers and bounded waits;
check actual maps, charges, reverse slots, TTL rings, floor, recency and
AOF bytes separately from replies. No performance ranking or timed workload.

| ID | Required evidence |
| --- | --- |
| M6-01 Accounting | Reconcile global and local R/P/V/A after empty/binary inserts, identical, growing and shrinking overwrite, first/renewed TTL, duplicate DEL, expired removal, maintenance, v2 composite and replay. Hold a snapshot across eviction and overwrite; its bytes survive while A falls. Check equality and one-over of each limit, wide arithmetic at platform extrema, disabled behavior and high-water capacity exclusion. |
| M6-02 Budgets | Test every S=1..64, remainder and B<some shard-share requirements, hot-key and hot-shard skew, all idle capacity usable, empty shard rejected under saturated global cap, nonpower-of-two routing and index 63. Compete for R, P and A separately. Changed S/seed on replay and lowered limits at historical pressure. |
| M6-03 Recency | Script stamps around tick max, era carry and final saturation; prove no scan, no reversal, deterministic binary ties. Test every touch/no-touch operation, duplicate EXISTS, failed and cancelled SET, expired misses and read reply loss. GET must complete with accounting held elsewhere; unrelated shard touches independent. Recovered recency starts at zero. |
| M6-04 Index and bound | Script partial Fisher–Yates draws, zero/one/small population, target exclusion, selected exclusion, repeated draw values, swap last/middle, empty keys, sparse high-capacity maps and all-live/all-volatile shards. Instrument at most 80 probes per check, 160 per SET and 16 distinct removals; no map scan or unbounded retry. Check all index removal paths and nonce wrap/rejection. |
| M6-05 TTL and pressure | D−1, D, D+1, expired priority within samples, expired target overwrite, insufficient same-shard victims and sample exhaustion, expired backlog elsewhere, rollback and unavailable clock. One effective sample per check; no new sample without pressure. Verify ordinary maintenance still 8 × 4 and exact DBSIZE. No unrelated physical removal on rejection. |
| M6-06 Admission and preparation | Test pair too large even alone, entry-before-payload-before-A errors, record byte overflow, each map/index/key/value/handle preparation failure, rejected growth retaining old TTL/value, fresh check even on failure, changed final victim set and cancellation before final lock. Inject failures before application and audit all library first-clone/reservation paths. No partial eviction or record/sequence on reported rejection. Inject encoder scratch provisioning and private index rebuild allocation failures before readiness. |
| M6-07 Concurrent publication | Manually pause two distinct-shard SETs between checks and contend for final capacity; only admissible final totals publish. Race GET snapshot, reversed duplicate DEL/EXISTS, expiry renewal, maintenance, DBSIZE and same-shard SET. No observer sees partial cuts; cancel queued and prepared futures, verify guards and permits reusable. |
| M6-08 Codec | Independent golden v1 fixtures and v2 prologue/header/metadata/CRC and EVICTSET bytes; all arities 1–16 victims, 0/17 invalid, empty/binary keys and value equal to key, duplicate victims/target, exact max bulk/N/offset and one over, malformed RESP, wrong magic and versions, recomputed CRC corruption, sequence/chain/time/marker errors. Fragment reads/writes and cut each small fixture at every byte, including partial CRC, infeasible declared length and duplicate known prefix. |
| M6-09 Historical replay | Model many historical replacements and evictions, mixed legacy and v2 effects in a v2 pair, changed routing including 1/3/16/64 shards, disabled live eviction on reopen, no pressure under larger limits, pressure sweep only D<T, victims missing or expired, victim at equality, invalid target inclusion, rollback after read-only miss, changed restart deadline and unavailable clock. No resampling or dependence on recorded access order; repeated same-time restart equals model. |
| M6-10 File and crash | Real files with controlled kill at preappend, short/partial write, full append before apply, partial application interruption, applied before barrier/reply and after barrier. Exercise all policies, zero write/ENOSPC/EIO/ambiguous outcome, metadata and sync failure; restart sees entire composite or prior prefix or fail-closed tail/corruption. Check no append behind tail and no automatic repair, approved repair revalidates exact pair/version and semantics including matching witness or missing-CRC-only inference, no stale temp cleanup on mismatch. Simulate suffix loss separately from child kill. |
| M6-11 Startup and security | Every override valid/invalid including non-Unicode, missing/mismatched format selection, format 1 legacy reopen, format 2 both policies, invalid auth/exposure combined with invalid M6 settings, unsafe/unsupported filesystem, recovery failures before readiness, no initialization or metadata effects on invalid configuration. Pending AUTH/metadata/QUIT execute no storage or queue/clock/recency work. Static error budgets and ordered loopback pipelines on both backends. |
| M6-12 Owner lifecycle | Saturate 16 permits; drop before handoff, after handoff and across append/apply/sync, delay barrier and trigger shutdown/watchdog. No later turn sees partial eviction; exact acknowledgement timing under each durability mode, including everysec no timer reset and never's independent floor barrier. Reopen after lost reply and fatal stop. |
| M6-13 Integrated | Retain all M2–M5 default Rust tests, existing compatibility/differential checks with disabled eviction, real TCP and model-driven explicit eviction tests, review new error mappings and effect limits, dependency/unsafe and allocation audit, operator documentation and remaining risks. No EXP-002 execution or host qualification. |

## Review questions and limitations

Review the nominal 256-byte allowance, elastic/local pressure trade-off,
fixed five-by-sixteen sampling limits, recency touch policy, bounded record
rejection and format-2-only opt-in with no migration before authorizing
implementation. Confirm the structural prefix proof and semantic repair
adapter can reuse existing M4 machinery without weakening format 1. Validate
`Bytes` sharing and allocation-free composite application against the
locked versions. Fault injection and finite schedules cannot establish
allocator survival, latency, RSS bounds, uniform samples, global LRU or
power-loss guarantees. Sampling quality, skew impact and actual metadata
cost remain measurement questions for separately authorized work.
