# FerriteKV expiration contract

**Accepted M3A implementation contract.** M3B storage, M3C command and
TCP integration and M3D maintenance are accepted. M3E integrated verification
and final functional acceptance are recorded in
[M3 acceptance](milestones/M3-ACCEPTANCE.md). The first section records the
accepted M2 foundation.

## Accepted M2 foundation

The starting point is `m3/concurrency-ttl` at
`e068dd83636742837b6c460ca919fae51eeb3b6b`. The
[M2 acceptance record](milestones/M2-ACCEPTANCE.md) covers
`m2-functional-baseline` at `0e6d5e2806be757d7288cc1ae6f7df31086f86d7`.
EXP-002 remains outstanding. Historical evidence stays frozen and primary
execution and public primary reporting remain disabled.

| Current path | Constraint carried into M3 |
| --- | --- |
| [Configuration](../src/config.rs), [startup](../src/main.rs) and [listener](../src/server/listener.rs) | Validate before allocating. Share one `Arc<Store>` per server. Keep loopback binding, bounded admission, watch shutdown and handler drain. |
| [Connection](../src/server/connection.rs) → [parser](../src/command/mod.rs) → [executor](../src/command/executor.rs) | Decode one bounded RESP2 frame, parse a typed command, borrow the store, encode and write one response in order. Only storage suspends the executor. See [ADR-001](adr/001-command-boundaries.md) and [protocol](PROTOCOL.md). |
| [Storage](../src/storage/mod.rs) | `Store::shard_index` routes byte slices to 1–64 fixed Tokio mutexes (default 16). Each protects a randomized `HashMap<Bytes, Entry>`. Copy visible bytes on insertion, reuse stored keys on overwrite and clone immutable GET snapshots. See [ADR-002](adr/002-binary-ownership.md) and [ADR-003](adr/003-shared-storage.md). |
| `shard_mask`, `lock_shards`, `Accounting` | Lock distinct shards in ascending order, accounting last. GET and EXISTS need only shards. DEL publishes a whole batch. DBSIZE reads the exact live count under accounting alone because every resident is live. See [ADR-004](adr/004-command-atomicity.md). |
| `set`, `admit_set`, `prepare_set` | Retain the shard across two global checks. Prepare without accounting. Recheck even on reservation failure. The default inclusive ceilings are 100,000 entries and 64 MiB of key and value bytes. See [ADR-005](adr/005-storage-admission.md) and [resource limits](SECURITY.md#library-commands-and-storage). |

The [architecture](ARCHITECTURE.md) separates command application from reply
delivery. Dropping a waiting future releases guards and temporary buffers.
Synchronous application survives loss of the reply. M3 preserves this rule.

## M3 command contract

Add only `EXPIRE key seconds` and `TTL key`. Retain plain SET and all other M2
forms. Exclude PEXPIRE, PTTL, PERSIST, conditional EXPIRE and all SET options.
No protocol extension, AOF, eviction, configuration override or new dependency.

### Compatibility evidence

The reference is **Redis 6.0.16**. This design uses its tagged source.
No Redis server was run for M3A.

- The [command table](https://github.com/redis/redis/blob/6.0.16/src/server.c)
  specifies total arities 3 and 2. [Object conversion](https://github.com/redis/redis/blob/6.0.16/src/object.c)
  uses [string2ll](https://github.com/redis/redis/blob/6.0.16/src/util.c)
  for byte strings. Its zero special case excludes `-0`.
- [expire.c](https://github.com/redis/redis/blob/6.0.16/src/expire.c)
  parses before lookup, handles a newly assigned time at or before now as
  immediate deletion on a standalone server, and rounds remaining milliseconds
  to the nearest second with ties up. Its signed multiplication and addition
  have no overflow checks. M3 defines safe behavior outside their valid range.
- For **already stored** deadlines, both
  [keyIsExpired](https://github.com/redis/redis/blob/6.0.16/src/db.c)
  and [activeExpireCycleTryExpire](https://github.com/redis/redis/blob/6.0.16/src/expire.c)
  use strict `now > deadline`. Equality is live. Plain
  [SET](https://github.com/redis/redis/blob/6.0.16/src/t_string.c)
  clears the deadline through [genericSetKey](https://github.com/redis/redis/blob/6.0.16/src/db.c).
  Redis's `dbsizeCommand` reads dictionary size. FerriteKV keeps its stronger
  exact-live snapshot even when cleanup lags.

### Parsing and replies

Only names ignore ASCII case. Keys are arbitrary case-sensitive bytes,
including empty, NUL, CRLF and invalid UTF-8. Retain decoded `Bytes` ownership.
Validate arity first, including trailing arguments. Parse seconds from the
entire bulk payload as ASCII `0` or `-?[1-9][0-9]*`. Reject an empty field,
sign alone, plus, negative zero, leading zeros, spaces, fractions, exponent
notation, non-ASCII digits and embedded or trailing junk. Reject lengths
over 20 bytes early. Use checked signed accumulation (subtract digits for
negatives) through the inclusive `i64` range. Never negate `i64::MIN`.

| Command and state at the decision | RESP2 result and effect |
| --- | --- |
| `PING [message]`, `ECHO message` | Unchanged PONG or binary bulk echo. No store access. |
| `GET key` | Bulk snapshot if live, including an empty value. Null bulk otherwise. |
| `SET key value` | On success return OK and install a permanent value, even for identical bytes. Rejection leaves the old value and absolute deadline intact. |
| `EXISTS key [key ...]` | Count each live argument, including every repetition. |
| `DEL key [key ...]` | Count each live key once. Missing and expired keys contribute zero. |
| `DBSIZE` | Exact number of live keys at one instant. |
| Valid `EXPIRE`, missing or expired | Integer 0. Never renew an expired key. |
| `EXPIRE`, live, seconds ≤ 0 | Integer 1. Immediately remove the pair, including any deadline. This includes `i64::MIN` without multiplication. |
| `EXPIRE`, live, seconds > 0 | Integer 1. Assign or replace the deadline relative to this decision, even if shortening or assigning the same deadline. |
| `TTL`, missing or expired | Integer −2. |
| `TTL`, live permanent | Integer −1. |
| `TTL`, live volatile | Integer seconds. For remaining milliseconds `r = deadline - now`, return `r / 1000 + int(r % 1000 >= 500)` using integer division. |

Use typed `Expire { key: Bytes, seconds: i64 }` and `Ttl(Bytes)`. Storage
takes binary slices and signed seconds, returning an applied flag or typed
expiration error, and a TTL state (missing, permanent or remaining milliseconds).
Keep time arithmetic and liveness in storage. The executor maps states to
integers, including the rounding above, without adding 500 to a near-maximum
duration. The quotient plus one fits `i64`. Keep M2 checked count conversions,
pre-DEL argument bound and direct empty-list rejection.

| Failure | Static error body |
| --- | --- |
| Wrong arity, including conditional EXPIRE | `ERR wrong number of arguments for EXPIRE` or `ERR wrong number of arguments for TTL` |
| Bad integer, signed range or positive deadline overflow | `ERR value is not an integer or out of range` |
| Unavailable clock for positive assignment | `ERR expiration clock unavailable` |

Keep existing unsupported-command, unsupported-SET-options and storage errors.
Never echo request data. The new integer error takes 46 wire bytes including
prefix and CRLF, exceeding the M2 static-error maximum of 43. Update the
[response budget](PROTOCOL.md#tcp-response-limits-eng-010) in M3C. Signed
integers still fit 23 bytes. Command errors consume one frame and allow the
next pipeline request. Malformed framing remains terminal. Retain backpressure,
independent I/O deadlines and shutdown checks.

## Time and visibility

Associate each volatile entry with an absolute, nonnegative Unix millisecond
deadline `D` representable in `i64`. Use an optional expiration record so
permanent has no numeric sentinel. At effective time `T` a resident is live
iff permanent or `T <= D`. It first becomes logically absent at `D + 1` ms.
Implement the comparison directly, without computing a successor. A TTL of
zero can describe a live key. No timer needs to fire for visibility to change.

### Clock boundary

- Give each store a private synchronous `Clock: Send + Sync` source returning
  a fallible `u64` reading. Keep existing constructors and supply an internal
  clock-injecting constructor for tests. Use a shared manual clock with
  explicit set, advance, failure and read count. Sampling must be short,
  nonblocking and free of storage callbacks.
- Production reads `SystemTime::now().duration_since(UNIX_EPOCH)`, truncates
  submilliseconds via `as_millis()` and checks the conversion from `u128`.
  Treat pre-epoch and unrepresentable readings as failures. Keep Tokio
  monotonic time for scheduling and I/O only.
- Maintain a per-store atomic `u64` high-water mark, initially zero. On a
  valid reading publish and use the maximum of the reading and the previous
  mark in one atomic `fetch_max` operation (use the returned prior value
  when larger). This is the effective time observation. Use sequentially
  consistent ordering for simplicity. Compare by widening nonnegative
  deadlines to `u64`. A valid time above `i64::MAX` expires every possible
  deadline, including `i64::MAX` itself.
- A forward jump can expire many keys irreversibly. A backward step freezes
  effective time until wall time catches up. Use the floor also for new
  deadlines during rollback. This can prolong real elapsed lifetimes but
  cannot make an observed expiration live again within this store. An
  unobserved wall-clock excursion has no effect. This policy and one reading
  per decision are FerriteKV choices.
- On a failed reading, use the atomic floor for existing deadlines, preserving
  infallible M2 reads and deletes. Reject new positive assignments with the
  clock error. Skip the affected cleanup pass. Nonpositive EXPIRE still
  evaluates liveness at the floor. A persistent failure can leave stale
  values visible and capacity occupied indefinitely. Set a per-store atomic
  failure flag for M3D to report outside storage guards. Never derive a deletion from an
  invalid timestamp. Future recovery requires a valid clock.

### Decision order

Use one time observation **after the last required lock acquisition** for
each decision that depends on time. Reuse it across the whole batch, including
duplicates, and for both liveness and deadline arithmetic. No sampling at
decode, enqueue, first shard of a batch or response delivery. The protected
sample fixes the logical instant for a timed operation. Complete all changes
and publish counters under those same guards without suspension. A tick
during synchronous work cannot split the operation. A later command can
observe a different time even on the same connection.

For positive EXPIRE, storage first checks `seconds.checked_mul(1000)` before
locking. Then take the shard and accounting, sample once, require a valid
reading, convert effective time to `i64` and use checked addition. Conversion
or sum overflow gives the integer error. Perform these checks before deciding
presence, even on a missing key and for directly constructed commands. An
error changes no pair, deadline, index or charge. For nonpositive seconds
skip arithmetic and use the same protected liveness decision. Observing time
can advance the floor even if a command fails.

## Residency, admission and atomicity

Let `S` denote the shard count. For every committed state let `R` be the
sum of map lengths, `P` the sum of
stored key and value lengths, and `V` the number of residents with deadlines.
Keep `Accounting.entries = R`, `payload_bytes = P` and add `volatile = V`.
At time `T`, let `X` count deadline-bearing residents with `D < T`. Thus
`0 <= X <= V <= R` and live size is `R - X`. Time alone changes neither
the maps nor the three counters. Expired residents remain fully charged.
The logical payload charge excludes index links, spare buckets, allocator
overhead, prepared copies and outstanding snapshots. Neither ceiling bounds RSS.

Keep ascending shard acquisition followed by accounting whenever both are
needed. No accounting holder may wait for a shard. Only acquisition of the
next required lock can suspend while guards are held. No I/O, timer wait or
yield under storage guards. Use checked counter transitions from actual
stored lengths and publish all three totals together. Perform every fallible
preparation before editing any map, expiration link or charge.

### Foreground operations

- **GET and TTL** take one shard. **EXISTS** takes all indicated shards
  once using the original mask algorithm, then walks the original arguments.
  Filter lazily at one time. These reads need no reclamation or accounting.
  A cloned GET snapshot survives expiry, deletion and replacement.
- **DEL** takes the distinct shards then accounting. Sample once. Remove
  each encountered resident, also reclaiming expired ones. Count only those
  live at the sample. A duplicate finds no second resident. Release charges
  once and publish once for the batch. Empty storage DEL and EXISTS remain
  zero without locking.
- **EXPIRE** uses the order above. A valid request encountering an expired
  resident reclaims it and returns 0. On a live key, immediate deletion
  uses the same removal path as DEL. First positive assignment links the
  entry and increments V. Renewal only changes D. Neither charges more
  payload nor consumes another entry.
- **Removal** under shard and accounting detaches any expiration links,
  decrements V if linked, removes the stored pair and subtracts one entry
  and its two lengths. Use this same transition for cleanup. No deferred
  key-only deletion can race a new value. The first remover wins and later
  operations re-evaluate the current occupant under the shard.

### SET across the admission gap

1. Lock the target shard and inspect **physical** presence and old value
   length. Hold that shard until return. Insertion charges one entry first,
   then key and value bytes. Replacement keeps the key and slot, subtracts
   the old value length and adds the new length. Use this same calculation
   for a live or expired resident. Check under accounting. A failed check
   decides rejection immediately.
2. Release accounting only. Reserve map space for insertion and copy the
   pair, or copy only the replacement value. Reserve no logical capacity.
   Do not unlink the old deadline.
3. Reacquire accounting and recompute against fresh totals, including V.
   A limit error wins over a preparation error. On either failure leave
   the pair, links and counters unchanged. The original deadline keeps
   running. Spare capacity may remain.
4. On success unlink any old expiration, decrement V exactly once if needed,
   install the permanent value and publish the new totals synchronously.
   This is the SET linearization point. No time sample is required because
   SET is unconditional and both checks use residency. Crossing D during
   either wait or preparation never changes the charge calculation. A
   failed overwrite cannot revive a value that expired while waiting.

No search for unrelated expired keys, even on the same shard. A different
key may be refused at either ceiling with DBSIZE below the entry limit.
For example, with a single slot occupied by expired A, GET A misses and
DBSIZE returns 0. SET B still fails. DEL A returns 0 but frees the slot,
after which SET B can succeed. SET A could instead have reused the slot.
Library stores without a cleanup driver retain untouched charges until a
foreground removal or replacement.

### M6 interaction

The [M6 memory contract](MEMORY.md#admission-and-bounded-sampling) defines
an optional pressure path for SET implemented in M6D library storage and
enabled through explicit M6E startup configuration.
The accepted M3 noeviction path retains exact local R/P/V with an optional
nominal ceiling. The common removal transition repairs dense resident
index slots when sampled LRU is enabled. Expired residents remain charged until physical removal,
and the deadline equality and monotone-floor rules are unchanged. Sampled
pressure decisions use a lazy effective time at each admission check and
stage expired residents ahead of live candidates within the sample. No
victim is removed on a rejected SET. A prepared composite removal and SET
publishes counters, expiry links and sampling slots together. Durable live
victims require an explicit atomic record, while expiry removals retain their
historical D < T proof. Background maintenance and exact DBSIZE keep their
existing bounds and semantics. See the [durable transition](MEMORY.md#durable-transition). The private
composite preparation preserves its final time through application.
Historical replay may sweep proven dead residents at a record timestamp
when admission requires relief, including recomputing an expired target
after that sweep. M6E integrates the prepared effect with the file owner, including durable
clock-floor publication before append and before releasing rejected turns.
The [M6F integrated evidence](milestones/M6-ACCEPTANCE.md#integrated-source-and-evidence-matrix)
retains the existing expiration suite and Redis TTL comparison brackets.

### Exact DBSIZE

1. Read accounting alone. If V is zero, return R at that protected read.
   This constant-work path preserves progress past a blocked shard.
2. Otherwise **drop accounting** and discard the preliminary totals.
   Acquire all shards in ascending order using the existing guard array
   and a mask valid also at 64 shards. No writer can now change a map
   or deadline. Sample once after the last acquisition.
3. Sum current map lengths and subtract each expired member of the per-shard
   expiration lists below. Use checked arithmetic. No second accounting
   acquisition is required. Use current lists even if V fell to zero during
   acquisition. Release all guards before returning the count.

This gives a simultaneous snapshot, including across a multi-shard DEL.
Separate unlocked shard counts could combine states that never coexisted.
The slow path takes S locks and visits V linked entries, worst case every
resident. It performs O(S + V) length reads and keyed lookups in total,
with hashing proportional to visited key bytes and collision-dependent
probe costs. It avoids scanning spare map capacity. Waiting for later shards
blocks earlier ones. A full traversal can delay unrelated clients and
cooperative shutdown. This is an explicit cost of exactness, with no fixed
latency guarantee. DBSIZE never runs cleanup.

### Cancellation

Before the final acquisition, dropping a future releases all earlier guards,
queued permits and prepared bytes, including after a permit handoff before
repoll. No logical rollback is needed. Time may still pass. Once protected
application starts it finishes synchronously. Release guards before response
construction and delivery. Shutdown wins a simultaneous ready poll in the
connection's biased select. A signal racing synchronous work may still leave
the mutation committed. Preserve this distinction in tests.

## Bounded reclamation

### Choice and index invariants

Use one circular doubly linked list of volatile residents per shard. Keep
the links in the optional expiration record alongside D. Store the previous
and next **stored key** as cloned `Bytes` handles, never borrowed map
references or caller slices. The shard holds an optional cursor key and
list length. This length is local index metadata, never an admission quota.
No pointer into a movable bucket, unsafe code or separate timer allocation
is needed. Handle clones share normalized key backing. Account for the
inline space cost even on permanent entries and the usual allocation
limitations of [binary ownership](adr/002-binary-ownership.md).

- Empty means no cursor and length zero. A singleton links to itself.
  Otherwise following next from the cursor visits exactly the recorded
  length of distinct volatile keys and returns to the cursor. Previous
  links are reciprocal. All keys belong to this shard. The sum of lengths
  equals V. A volatile resident has exactly one position, even after many
  renewals. No removed key remains referenced by the index.
- Append before the cursor so new assignments go behind waiting entries.
  Renewal keeps its position. On removal splice the two neighbors together,
  advance the cursor if removing its key and clear it on the last removal.
  Clone the needed handles before editing neighbors with separate short
  mutable borrows. In a two-member list both neighbors are the same entry,
  so update both fields. These operations run under the owning shard with
  accounting last for membership changes.
- Index space is fixed per resident plus one cursor and length per shard,
  O(R + S), independent of past assignments. Extra handles reference keys,
  never values. List edits take a constant number of keyed map operations.
  Long keys increase hash cost and two neighbor handles enlarge each entry.
  No independent collection retains a historical high-water capacity.

| Alternative | Reason to defer |
| --- | --- |
| Periodic map iteration | Taking K results can traverse many empty buckets. Restarting can repeatedly miss later keys. Full scans hold the shard for capacity-dependent work. |
| Dense vector of volatile keys with reverse slots | Direct indexing works, but swap removal needs cursor repair and retained vector capacity can follow historical peaks across shards. Growth also adds a fallible assignment step. |
| Deadline heap | Appending on renewal leaves stale records without a bound. An indexed heap can bound space and prioritize due keys at the cost of arbitrary deletion, position maintenance and growth handling. |

### One cycle and lifecycle

Initial engineering constants are a **10 ms delay**, at most **8 distinct
shard visits** and **4 candidates per visited shard**. They are testable
limits, without a throughput or reclamation-time target.

1. A single driver owns the next shard index. Visit `min(8, S)` consecutive
   shards modulo S, advancing even for empty and contended shards. Attempt
   the shard with `try_lock`. Skip if busy or empty of volatile entries.
   Try accounting last. On failure immediately release the shard and skip.
2. With both held, sample once for this shard. On source failure skip it.
   Inspect at most `min(4, initial_list_length)` successive cursor entries.
   Read the current deadline from the map. If expired, remove and release
   charges through the common path. Otherwise move the cursor to next.
   Publish the resulting totals and drop both guards before the next shard.
3. No list search, map iterator, global sweep, queued retry or catch-up loop.
   Per cycle there are at most 8 shard attempts, 8 accounting attempts,
   8 samples, 32 candidate decisions and 32 removals. Each decision uses
   a fixed number of direct key operations at most, including up to two
   neighbor repairs. No expired backlog changes those limits. Hashing,
   collisions, deallocation and scheduling still preclude a hard CPU or
   wall-time bound. Retain the wire key cap and library caller limits.

Every shard gets an attempt within `ceil(S / 8)` completed cycles. Successful
visits advance past or remove candidates. Appending behind the cursor and
renewing in place prevent new assignments from continually overtaking an
existing candidate. Repeated successful visits with a working clock reclaim
a continuously expired entry. Persistent contention, clock failure, worker
delay or shutdown can defer reclamation indefinitely. Visibility remains
independent of the driver.

In M3D expose one synchronous bounded cycle through storage with a small
driver-owned cursor. Keep scheduling in the executable. After successful
bind, clone the store handle before moving it into the listener closure.
Poll one pinned maintenance future alongside the signal and listener in
`run_server`. Sleep before the first cycle and again after each completed
cycle. Use Tokio time only for that delay. No task per key or detached
worker. Check the watch state before work and select shutdown first during
the delay, treating channel closure as stop. Consume any clock-failure
flag here for rate-limited diagnostics after guards are released.

Scope the future so signal, listener return (including error) or parent
cancellation drops it and its store handle. On signal publish the watch
stop and drop maintenance before awaiting listener drain. If maintenance
observes stop first, follow the same drain path. Preserve the listener's
connection grace period and abort/join behavior. A synchronous cycle already
underway can finish before cancellation is polled. No guard survives into
sleep or drain. Embedders can drive cycles independently of TCP.

## Persistence boundary

At M3 acceptance, ENG-001 and ADR-006 remained open. The
[M4A persistence contract](PERSISTENCE.md#open-question-for-adr-006) now
defines their approved design. M3 does no serialization, append, replay
or durable coordination. The intended validate, canonicalize, append,
apply and reply order and the configured durability policy still apply.

- The accepted positive assignment must carry the **actual D decided once**
  in an ordered internal RESP mutation. Never rebase seconds on append or
  replay, persist a Rust Instant or expose an extra client command. A live
  immediate expiration is a delete. SET replaces value and clears D. DEL
  preserves the accepted batch effect. No rejected mutation, failed
  preparation, missing-key no-op or read enters the log.
- Replay complete valid records in append order before opening the listener.
  Reconstruct each key's successive versions privately. Do not drop a value
  just because an intermediate deadline has passed at restart. For example,
  a renewal accepted before D1 may install D2 with D1 < recovery time < D2.
  Early filtering would lose the live value. Later SET cancels both deadlines
  and later DEL removes the version it follows. Never replay an old cleanup
  against a replacement.
- Apply the same strict expiration predicate to the resulting state at a
  valid recovery time before exposure. Discard expired versions and rebuild
  charges and lists from survivors. Continue filtering on every access.
  Reject malformed complete, unknown or corrupt records. Only truncate a
  genuinely incomplete tail at the documented boundary.
- Absolute deadlines prevent restart from refreshing a duration. The
  in-memory time floor alone cannot prevent resurrection after a clock
  rollback across restart. Durable integration must establish trustworthy
  recovery time or durable evidence of expiry (including ordered removals
  or a time floor as needed). If safe visibility cannot be established,
  fail recovery before serving. Never assume the process-local floor survives.

ADR-006 defines the design for stable admission and allocation across
append, time passing during append, ordering of reclamation relative to
later writes, bounded replay, failure and cancellation. The
[M4E runtime](PERSISTENCE.md#m4e-runtime-integration) drives the private
file owner and its rotating maintenance cursor. The owner persists each
floor advance before another observation or reuse of released capacity.
The separate M3 maintenance future runs only in memory mode.

## Deterministic regression matrix

Use the injected clock and bounded waits. Drive futures by manual polling,
controlled mutex handoffs and barriers. Timeouts detect hangs. Do not use
elapsed sleeps to establish expiration or infer a particular scheduling
order. Discover keys with the store's actual routing seed. Cover 1, 3, 16
and 64 shards, including index 63.

| Stage and case | Setup and required observation |
| --- | --- |
| B/C · Boundary | At T=1000 assign 2 s, giving D=3000. At 1500, 1501, 2500, 2501, 2999, 3000 and 3001 expect 1500, 1499, 500, 499, 1, 0 ms and missing in storage. Expect TTL 2, 1, 1, 0, 0, 0 and −2 on the wire. GET, EXISTS and DBSIZE include equality and exclude 3001 even without cleanup. |
| B/C · States and renewal | Check missing (TTL −2, EXPIRE returns 0) and permanent (TTL −1). Extend at D−1 and at D in separate fixtures. Shorten a 10 s deadline to 1 s immediately. Cross each superseded deadline and check only the replacement governs. After expiry, renewal returns 0 and reclaims. |
| B · Immediate removal | On permanent and volatile keys use 0, −1 and signed minimum. Expect 1, then missing, repeat returns 0. On an already expired key expect 0. Reconcile charges each time. |
| B · Time failures | Count source reads per timed decision. Advance past D then rewind before D on another shard and confirm no revival. Exercise a frozen floor, forward leap, failure before first sample, pre-epoch conversion, out-of-range milliseconds, failed assignment and recovery of the source. |
| B · Arithmetic | At T=807, 9223372036854775 s reaches signed maximum. At 808 addition fails. One more second overflows multiplication even at zero. Test missing and live targets, direct calls, unchanged deadlines, TTL near maximum, equality and one tick beyond signed maximum. |
| B · Admission | Fill each ceiling independently and both together. Expire A without removal. A different key on the same or another shard fails, entry error first. Replace A at capacity, shrink and grow, then repeat with DEL A returning 0 and retry the other key. Include the empty pair. |
| B · SET gap | Queue a competing shard ahead of the final accounting check, pass D, then let the competitor consume or free bytes. Check permanent successful replacement, initial and final rejection and limit-error precedence over a simulated preparation failure. Compare old bytes and D on failure before and after expiry. |
| B · Binary batches | Use empty keys and values, NUL, CRLF, invalid UTF-8 and case variants. With A live and B expired, EXISTS A B A B returns 2, DEL B A A B returns 1 and another DEL returns 0. Keep an earlier GET handle readable. |
| B · Reconciliation | With time frozen, lock all shards then accounting. Independently reconstruct R, P, V and live size from the maps. Check routing, ceilings, reciprocal links, unique coverage and list lengths. Compare public DBSIZE separately after unlocking. Preserve M2 checks. |
| B · Exact size | Hold a shard with V=0 and require DBSIZE progress. With V positive block the final shard, cross D, then release. Race last deadline removal and first assignment with the preliminary read. Require a single valid snapshot, including whole-batch DEL before or after, never a mixture. |
| B · Races | Queue GET, SET, DEL and EXPIRE in both orders on one key. Advance across D while blocked on shard or accounting. Check no stale GET, no renewal of a dead value and no double release. At fixed times check small concurrent histories against a sequential resident and deadline model. |
| B/C · Cancellation | Drop waiters on first shard, partial batch, slow DBSIZE, EXPIRE and DEL accounting and each SET check, both blocked and granted before repoll. Verify unchanged state and subsequent progress. On loopback test shutdown with queued and committed mutations, prefix reply and skipped suffix. |
| C · Syntax and transport | Exercise mixed case, missing and extra arguments, each invalid numeric form, signed endpoints and one beyond each, excluded forms and fragmented frames. Pipeline errors between successful requests. Check exact RESP bytes, no input reflection, continuation and terminal malformed framing. |
| C · M2 regression | Exercise all seven commands with binary data, duplicate counts, unsupported SET options, admission errors, concurrent clients and reconnects. Use real loopback sockets, a shared injected store for exact time and bounded reads. |
| D · Index and budget | Drive cycles directly. Count attempts, candidate reads and removals with sparse high-capacity maps, all-due and none-due lists above budget. Test singleton, two neighbors aliasing, cursor and noncursor deletion, many renewals, overwrite, delete/reinsert and expiration during contention. Require no stale links or growth with renewal count. |
| D · Progress and shutdown | Hold a shard or accounting, verify skips and rotation, then release and verify progress. Trigger ticks with a controlled future. Stop before first tick, during delay, with tick ready and after a cycle. Test channel closure, listener error, parent drop and process signals. Verify no retained driver handle or work after exit. |
| E · Redis 6.0.16 | Isolate fresh loopback servers per the [differential guide](../tests/differential/README.md). Compare typed replies for grammar, arity class, missing/permanent, immediate delete, renewal, plain overwrite and binary keys. Use long positive durations and bound TTL by observed request intervals with rounding tolerance. Keep exact millisecond boundaries in fake-clock tests. Record intentional differences separately. |

For differential validation bracket each assignment through its TTL reply
with a monotonic timer on the same stable host. For duration N and elapsed
upper bound E milliseconds (round elapsed up and allow one millisecond for
clock quantization), require the integer in `[round_half_up((1000*N-E)/1000), N]`
when E is below the duration. Flag invalid timing conditions as inconclusive.
Do not require matching ticks across processes. Exclude signed arithmetic
overflow in Redis, unswept DBSIZE equivalence and clock jumps from exact
parity claims. Keep static FerriteKV arity wording tests separate.

Reuse [storage reconciliation](../src/storage/tests.rs),
[shard controls](../src/storage/tests/sharding.rs),
[bounded histories](../src/storage/tests/concurrency.rs),
[adversarial handoffs](../src/storage/tests/adversarial.rs),
[handler cancellation](../src/storage/tests/adversarial/tcp.rs),
[TCP tests](../tests/tcp_connection.rs) and
[executable tests](../tests/server_runtime.rs). Keep the M2 sequential
checker and cases intact. Add a separate timed model or explicit schedules
for TTL behavior. A start barrier alone does not prove overlap.

## Implementation sequence and review gates

1. **M3B · Storage only.** Add the private source and time floor, pure
   arithmetic and visibility helpers, optional linked expiration metadata,
   shard cursors and V. Implement link, unlink and common charged removal.
   Add storage EXPIRE and TTL operations with a separate expiration error
   type to preserve existing exhaustive storage error mappings. Adapt GET,
   EXISTS, DEL, both SET checks and DBSIZE. Complete B cases and storage
   cancellation checks. Keep existing constructors and M2 method signatures.
   No wire commands, scheduling or persistence yet.
2. **M3C · Commands and TCP.** Add parser variants, static errors, typed
   dispatch and TTL rounding. Update protocol and response sizing. Complete
   parser, executor and loopback cases, including shutdown. Until M3D,
   physical reclamation depends on foreground mutation.
3. **M3D · Maintenance.** Add the bounded cycle and executable driver,
   shutdown handling and diagnostic reporting. Complete budget, index,
   contention and lifecycle tests. Update architecture and resource notes.
4. **M3E · Verification and acceptance.** Review all transitions and run
   the matrix, existing M2 regressions and isolated focused differential
   checks. Record revision, tool and reference versions, actual results,
   divergences, unverified cases and remaining risks. Require repository
   verification and passing GitHub Actions before acceptance. Leave ENG-001
   and EXP-002 separate. No performance inference or primary campaign.

Each implementation increment requires the repository format, check, test,
Clippy, release build and diff checks and a separate engineering review.
This design authorizes no implementation or milestone acceptance.
