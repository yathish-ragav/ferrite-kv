# FerriteKV persistence contract

**M4A architecture accepted at `7295d7ca253d19cf8d71193af7cabdbb22eee612`.**
M4B format and structural validation passed independent review and CI at
`310c3b0c9fc3e8321bd5bd9c096880bbecfcdec4`. M4C storage transitions and semantic
replay passed independent review and CI at
`4e8dcf6b7d9442b4f8303475e9f8d89a7cbac432`. M4D passed independent review at
`6fd33993db86654ff8962f9b740b0636e32b0520` with the ext4 CI correction at
`3913d1f711c1d55d6a6f28d5a550151141312321` (green run #46).
[M4E runtime integration](#m4e-runtime-integration) passed independent
review and CI at `031debfea0b3fa222672174312431d612b7d9d27` (run #47).
[M4F verification](milestones/M4-ACCEPTANCE.md) passed independent review
and CI at `4f33febbbb1bde732079d49848c3adeb872bc8f4` (run #48).
M4 is functionally accepted and ENG-001 is closed within the defined contract.
In-memory operation remains the default.

## Open question for ADR-006

Can one owner guarantee that every logged mutation was admissible, has a
completion owner and replays in the same order, even across cancellation,
expiration and disk failure? [Accepted ADR-006](adr/006-persistence-ordering.md)
traces the existing code, compares alternatives and selects a bounded
single coordinator. The ENG-001 design gate is satisfied. The verification
record maps the storage and runtime evidence to the failure matrix.

The contract separates five events for a successful mutation. Losing
the connection after any of them can leave the client unsure of the result.

| Event | Meaning |
| --- | --- |
| Handoff | The bounded queue owns the command and reply slot. The command can still be rejected. |
| Decision | Storage fixes the result and effect under exclusive access, including any time observation. No other store operation enters until this turn ends. |
| Append | The OS has reported every byte of the record written. This is acceptance and imposes a completion obligation. |
| Application | The prepared map, expiration index and accounting transition is complete in memory. |
| Acknowledgement | The owner releases a successful command result for response construction after meeting the selected policy. Socket delivery is separate. |

Synchronization has its own completion point. It can follow acknowledgement
or never be requested for a particular append. A surviving valid record is
replayed even if the process never learned the write outcome.

## Execution and admission

### Ownership and bounds

One supervised blocking thread owns the AOF, recovery state and a private
store from startup through close. No other handle can execute against that
store. Keep storage decisions in storage, record and file logic in persistence,
typed validation and response mapping in command, and networking in server.
Reuse storage primitives through a private exclusive path. Never route a
durable operation through an independently writable public store. No
synchronous storage lock may cross an await. No storage guard may cross
file I/O, a channel wait or network I/O.

- Send SET, DEL, EXPIRE, GET, EXISTS, TTL and DBSIZE through one FIFO.
  Process one turn at a time in successful insertion order. PING, ECHO and
  parser errors remain connection-local while healthy. One handler still
  waits for and writes each reply before executing the next frame.
- Use **16 permits total**, including queued and executing requests.
  Acquire asynchronously before enqueue, transfer the permit with the work
  and release on completion or disposal. Couple final insertion with the
  shutdown cutoff. No reserved permit can enqueue after closure. Use one
  bounded reply slot per request. The owner never waits for the receiver.
- Admit only independently backed arguments satisfying the [TCP limits](PROTOCOL.md#frozen-decoder-limits).
  The owner holds at most 16 × 2 MiB (32 MiB) of visible request bytes.
  One further decoded request per waiting connection (256 connections by
  default) can await capacity. Stop reading that connection while waiting.
  No unbounded send tasks, retry lists or per-command blocking jobs.
- Budget separately for one prepared SET (at most 2 MiB of copied payload),
  one maximum record buffer, bounded argument and link scratch, file metadata,
  handlers' input/output and retained GET snapshots. Logical store ceilings
  remain 100,000 residents and 64 MiB of key/value bytes by default.
  [These bounds do not cap RSS](SECURITY.md#library-commands-and-storage).
- The same owner schedules maintenance between turns. Use the M3 delay
  after startup and each completed cycle, rotating visits, try-lock order
  and 8 × 4 work bounds. A due cycle gets a turn even under steady load.
  Coalesce missed ticks. No queued cleanup by stale key, catch-up loop or
  independent maintenance driver. Check stop and due synchronization before
  taking more work. Hashing, scans and I/O can delay a turn indefinitely.

### One mutation turn

1. **Validate.** Preserve [command and integer checks](PROTOCOL.md#supported-commands),
   including the pre-DEL count bound. Reject invalid or unrepresentable
   effects before append. Allocate the queue, reply plumbing and bounded
   encoder scratch before reliance on them. No persisted raw request.
2. **Decide and prepare.** Take distinct shards in ascending order, then
   accounting where required. Only the owner can enter, so use exclusive
   access or uncontended acquisition. Preserve SET's two checks on physical
   residency, entry-before-byte precedence and the fresh check even on
   preparation error. Reserve insertion capacity in the actual target map,
   copy independent key and value bytes for insertion or only the replacement
   value. Leave old links and value intact. For every command precompute
   checked totals, exact edits, link repairs and the bounded result. Use
   owned handles or stable keys, never borrowed buckets across unlock.
3. **Freeze the plan.** Prepare every handle needed for application, including
   any first sharing of key backing for links. Account for neighbor aliasing
   and multiple deletions in the same ring. Use preallocated scratch or
   allocation-free sequential splices on current links. Finish all fallible
   sizing, sequence and offset checks, serialization and checksums before
   the first record byte. Drop storage guards before filesystem work.
   Publish any advanced [clock floor](#time-and-reclamation) durably first.
4. **Append once.** Only a fully prepared logical mutation gets a record.
   On complete append advance the accepted sequence. On an uncertain result
   stop service. Never retry the whole record, reuse its sequence while
   running, issue a normal rejection or continue behind a possible gap.
5. **Apply exactly once in this process.** Immediately install the prepared
   effect under the same guard order without allocation, I/O, suspension,
   time resampling or re-admission. Publish map, links and all three counters
   together. Drop guards, meet the [durability policy](#durability-policies)
   and release the result. A failed barrier never rolls back application.
   If completion becomes impossible, terminate service and require private
   recovery from the surviving file before any further observation.

If no logical change is needed, skip append and sequence allocation.
After any required floor update, finish any expired-resident reclamation
and release the zero result. A rejected command performs no reclamation.

The reservation is exclusive use of **all** state between steps 2 and 5.
No writer can spend capacity, invalidate a prepared insert or change a
version. No read, cleanup or resharding can intervene. A known preparation
failure leaves only possible spare capacity and time advancement. Return
the existing static error for command, clock and SET reservation failures.
Failure to provision required owner scratch prevents startup. Unexpected
encoding errors or invariant violations are fatal. Audit library calls
for hidden allocation before integration. Treat allocator aborts and
owner panics as crashes.

### Linearization and cancellation

For a completed time-dependent mutation the linearization point is the
protected decision sample, conditional on subsequent acceptance. For SET
and other untimed accepted mutations use synchronous publication. A timed
operation does not move its logical instant to the end of I/O. No observer
can distinguish the interval between decision and application because all
store turns exclude one another. The next turn sees the whole transition
at its own effective time. Rejections and no-ops linearize at their
deciding checks. Reads retain the [M3 snapshot rules](EXPIRATION.md#foreground-operations),
including one instant for a whole batch and exact live DBSIZE. Immutable
snapshots already returned can outlive a replacement.

Before successful enqueue, dropping the sender or losing the shutdown race
cancels without effect. **After handoff**, client cancellation only drops
the reply path, even before acceptance. The owner processes submitted work
through rejection, no-op or completion unless service fails. Never select
client cancellation against an append. A queued command abandoned on fatal
stop has no effect if it never began. A client without a complete reply
cannot infer that fact. No automatic retry, deduplication or exactly-once
client delivery. A later reader may receive its reply before the earlier
writer's reply reaches another socket.

## Time and reclamation

Preserve [M3 clock and command semantics](EXPIRATION.md#time-and-visibility).
Use one lazy effective Unix millisecond observation after the last required
lock for each timed decision. Use the maximum of the valid reading and the
store floor. An invalid reading uses the floor for existing deadlines,
rejects positive EXPIRE and skips that maintenance visit. Positive seconds
require checked multiplication before locking, then valid time, signed
conversion and checked addition before lookup, even for a missing key.
Nonpositive seconds bypass this arithmetic. A stored deadline D is live
at T = D and expired only at T > D. TTL still rounds half up.

- Record the effective floor T with each mutation. SET needs no new sample.
  Positive EXPIRE records the exact D decided at T. An accepted renewal at
  D1 can extend to D2 even if append finishes after D1. If it finishes
  after D2 the assignment still succeeded and the next read can miss.
- DEL counts each distinct live key once at its decision, and releases
  charges for all targeted residents. Valid EXPIRE on an expired resident
  returns zero and reclaims it. These physical removals of already dead
  residents and bounded background cleanup need no logical delete record.
  They finish in the owner's turn before any later SET can spend freed
  capacity. A later record's T proves that those versions were already
  expired. Reads leave expired residents charged.
- A process-local maximum is insufficient. A GET alone could see T > D,
  return missing, then a reboot at T < D could expose the key again.
  Maintain a small, separately synchronized [metadata file](#file-format)
  with the greatest published floor. For **every** advance, including
  reads, no-ops, arithmetic errors after sampling, recovery and maintenance,
  save the new floor before exposing the observation, appending a dependent
  record or reusing reclaimed capacity. Preserve the prior synchronized
  prefix in that update. No storage guard spans this write. For maintenance
  finish one visit and persist its advance before the next visit. Failure
  stops service. A crash may preserve time from a turn that never replied.
- This is an explicit durability cost even under `never`. Reads and idle
  maintenance can trigger metadata synchronization. There is no read or
  rejected command in the AOF. Advancing only on mutation, or periodically
  saving the floor, leaves a rollback window. No future time is precommitted.

## File format

Format 1 uses fixed binary framing around **one canonical RESP2
array of bulk strings** per record. All fixed integers are unsigned, big
endian. Magic strings below are literal ASCII bytes. Use CRC-32C throughout,
reflected polynomial `0x82F63B78`, initial and final XOR `0xffffffff`,
check value `0xe3069283` for ASCII `123456789`. Each CRC covers exactly the
preceding bytes in its indicated structure, excluding itself.

| Structure | Fields in byte order | Size |
| --- | --- | ---: |
| AOF prologue | `FKA1`, fresh 16-byte database ID, CRC u32 | 24 |
| Record header | `FKR1`, sequence u64, T u64, payload length N u32, preceding record CRC u32, header CRC u32 | 32 |
| Complete record | Entire header including header CRC, N RESP bytes, record CRC u32 | N + 36 |
| Metadata file | `FKM1`, same 16-byte ID, floor u64, synchronized sequence u64, exclusive end offset u64, last synchronized record CRC u32, metadata CRC u32 | 52 |

Sequence starts at 1 and increments by exactly one. The predecessor of
record 1 is the prologue CRC. Initial metadata has floor zero, sequence
zero, offset 24 and the prologue CRC. An advance of the synchronized prefix
stores the sequence, end offset and record CRC together, retaining the
latest floor. Check every conversion and addition, including file offsets
against the supported file range. Stop before exhaustion would wrap.
Reject gaps, repeats, reordering, broken predecessor links, decreasing T
or T above the saved floor. Verify the header CRC before trusting N.

Require `1 <= N <= 2,097,152`. The maximum record is **2,097,188 bytes**.
Require exact CRLF framing, at most 64 elements, 32 bytes per RESP header
including framing and 1,048,576 bytes per bulk. Use shortest unsigned
ASCII decimal for counts, lengths and deadlines (zero is `0`). No signs,
padding, nulls, nested values, extra frames or trailing bytes. Keys and
values are opaque, including empty, NUL, CRLF and non-UTF-8 bytes.
Require the exact uppercase opcodes and arities below. Reject even a
checksum-valid violation. Use a closed replay parser, never the network
dispatcher.

| RESP elements | When emitted | Replay effect and required state at record T |
| --- | --- | --- |
| `SET key value` | Every accepted SET, even identical bytes | Unconditionally install a permanent version. Clear any old deadline. |
| `DEL key [key ...]` | One batch of 1–63 distinct live removals, in first occurrence order, or one live nonpositive EXPIRE | Require every listed key live and unique. Remove the batch atomically. |
| `PEXPIREAT key D` | Successful positive EXPIRE including renewals | Require a live preceding version and D in signed nonnegative millisecond range. D must exceed T by a positive whole multiple of 1,000 ms. Replace only the deadline. |

`PEXPIREAT` is internal. It adds no client command. SET and the reduced DEL
cannot exceed the original bounded canonical request size. The deadline
form has only one key and at most 19 deadline digits. Missing targets,
pure reclamation, validation failures, admission rejections, reads and
credentials produce no record or sequence gap.

The checks detect many accidental changes. They provide no authentication,
protection against coordinated replacement of both files, guarantee against
checksum collisions or proof that an unsynchronized suffix once existed.

### M4B codec boundary

The library exposes the format-1 structures, canonical effects and a
read-only streaming validator in `src/persistence/`. The format limits
are fixed independently of configurable network decoder limits. CRC-32C
uses the fixed Castagnoli polynomial with a compile-time table and has
no added dependency. Encoders check length and reserve the complete
output before writing it. Decoded keys and values borrow the record
buffer, and DEL uses bounded argument references. No raw payload belongs
in a diagnostic.

The validator takes a reader, a measured file extent and the exact
metadata bytes. It checks database identity, the synchronized sequence,
offset and CRC, predecessor chaining and monotone record times bounded
by the saved floor. The supported offset range ends at `i64::MAX`.
Short reads and interrupted calls are handled within the measured
extent. A read error, early EOF or data beyond that extent fails the
scan. One reusable record buffer is bounded by the format maximum.

At EOF the result is a clean structural prefix or a possible incomplete
tail. The latter requires every available fixed field, canonical RESP
header, opcode, bulk terminator, distinct DEL key, deadline constraint
and available CRC byte to agree with a possible completion of the
declared size. An impossible prefix or malformed complete record fails.
The last structurally validated offset is diagnostic. A possible
incomplete tail conveys no permission for repair. The validator cannot
establish that a DEL or PEXPIREAT target was live or that a SET fit the
storage limits. The semantic validator below adds those checks.

### M4C storage and replay boundary

[Exclusive](../src/storage/exclusive.rs) owns a new store by value. A
prepared mutation borrows the entire store mutably and the request bytes
immutably. No shared store handle escapes. Preparation and application
use exclusive mutex access without acquiring guards. The shared API keeps
its existing ascending shard order with accounting last. A plan holds no
bucket references, locks or asynchronous work. Dropping it before acceptance
can leave spare capacity, shared key backing or a higher floor. Application
consumes it once. The file owner must complete accepted work even after
loss of the reply path, or stop and recover.

SET checks physical admission twice around reservation in the target map
and copying the visible payload. DEL bounds the original arguments, prepares
distinct resident removals and retains only live keys in the canonical
effect. EXPIRE fixes one absolute deadline or uses deletion semantics.
A no-effect plan can still reclaim dead residents. The owner can inspect
the effective floor on errors and the plan time on success. Serialization,
sequence and offset checks must finish before append.

Application installs prepared bytes, splices current neighbors sequentially
and publishes checked local and global R/P/V. Insertion spends
the reserved bucket and, when indexed, the prepared dense slot. M6B adds
an optional nominal ceiling to private preparation and verifies per-shard
charges during clean-EOF reconciliation. Private historical replay proceeds
without an active sampling index; an internal rebuild path reserves and
verifies the dense index before publication. With locked `bytes` 1.12.2, the first clone of a
Vec-backed key can allocate shared metadata. Preparation makes that clone
before the first link. All existing neighbors already share backing.
Application only retains shared handles or moves existing ones. This
reasoning depends on the library implementations and must be revisited on
upgrades. Allocator aborts remain crashes. The tests inject preparation
failures and check capacity and sharing without replacing the allocator.

[`validate_replay`](../src/persistence/replay.rs) runs the M4B scanner on
a measured reader. Each complete decoded record borrows the reusable buffer
until [storage replay](../src/storage/exclusive/recovery.rs) finishes. The
diagnostic boundary advances only after the exact effect matches the plan
and application succeeds. Any tail, structural or semantic error discards
private state. A pressure retry visits at most the initial volatile count
per shard at record T. Only clean EOF permits a fresh clock sample, final
expiry filtering, in-place ring reconstruction and checks of routing,
reciprocity and recomputed charges. The public report contains the prefix,
effective floor and surviving counts. The private state is discarded by
this read-only API. It authorizes no publication or repair.

[Deterministic tests](../src/storage/exclusive/tests.rs) include a
[flat sequential model](../src/storage/exclusive/tests/model.rs) on 1, 3,
16 and 64 shards, replay under changed routing, dropped plans and reply
receivers, and [fragmented streaming and recovery failures](../src/storage/exclusive/tests/replay_tests.rs).
Those M4C tests simulate record survival in memory. M4D adds separate
real-file tests.

## M4D file owner

The [blocking library API](../src/persistence/owner.rs) is available on
GNU/Linux. Use `FileOwner::open` with an absolute path to an existing
directory, explicit `OpenMode::Initialize` or `OpenMode::Reopen`, a
`Durability` policy, storage limits and shard count. Initialization
requires an empty directory apart from the stable `owner.lock`. Reopen
requires the lock file and the installed `data.aof` and `data.meta`.
Initialization uses a fresh OS-random ID, synchronizes the prologue and
directory and installs sequence-zero metadata. Both modes then run the
same streaming recovery, fresh clock check and mandatory barrier.

### Supported environment

- [File handling](../src/persistence/owner/files.rs) supports local ext4.
  It checks the opened directory with `fstatfs` and the mount ID and type
  via Linux procfs. It rejects other types, known disabled barrier or
  recovery options, unavailable mount information and files on different
  mounts. The host must provide trusted procfs, /dev/urandom, normal ext4
  journaling and reliable flush semantics. Filesystem identification cannot
  establish these hardware and operational properties.
- Use mode 0700 and the service UID for the directory. Each ancestor
  must belong to root or the service and deny group and other writes,
  except for root-owned sticky ancestors such as /tmp. Every component is
  opened separately without following symlinks. Files must be regular,
  single-link, mode 0600 and service-owned. Creation uses exclusive
  opens. Locking is nonblocking and advisory. The service account must
  have exclusive operational control throughout, including during repair.
- The target-specific `nix` dependency uses only the dir, fs and user
  features for safe, descriptor-relative traversal, enumeration,
  replacement and removal, filesystem and identity checks and checked
  close. Rust's file APIs provide locking, reads, writes and synchronization.
  No unsafe Rust is added to FerriteKV.
- Metadata replacement uses the reserved name `data.meta.tmp`. A stale
  temporary can be removed under lock only after validating the installed
  pair and checking its type, owner, link count, permissions and size.
  It can never substitute for missing metadata. Failed initialization
  can leave evidence that prevents another initialization.

### Driving one owner

The owner serializes storage calls by mutable access. `status` reports
the accepted end and last fully published metadata. A floor-only update
retains the synchronized sequence, offset and CRC even when the accepted
end is further ahead. Reads, arithmetic rejections, no-ops and each timed
maintenance visit must publish clock advances before the next observation.
Only `Error::Rejected` permits further turns after an operation error.
An I/O error, unexpected extent, invariant failure or application unwind
leaves the owner stopped. Drop it and recover privately.

Use `close` for checked shutdown. Dropping an owner skips explicit drain
and close checks. On Linux the acquired lock is explicitly unlocked by
the acquiring process after dependent descriptors are closed, including
on ordinary drop and unwind. The release-last ordering prevents a
temporarily inherited open file description from retaining ownership
after disposal. A forked child must never drive an inherited owner or
unlock its parent's lock. Checked close reports unlock failure. Drop
cannot report failure. If unlock fails or the process terminates without
running cleanup, a surviving inherited descriptor can retain the lock
until its last reference closes. With `Everysec` the first dirty append
sets an absolute monotonic deadline. Every turn checks it before new work. A blocking idle
caller can use `wait_for_sync`, or wake at `sync_deadline` and call
`sync_if_due`. The caller must drive the owner during idle periods.
`maintain` performs one bounded cycle. No thread, timer task, network
configuration or command submission queue starts in the library owner.
The executable uses the M4E driver below.

### Offline repair procedure

1. Stop service. Use [`RepairReview::inspect`](../src/persistence/owner/repair.rs)
   with the database directory, a separate empty private preservation
   directory, recovery limits and shard count. It locks the database,
   validates the installed pair and semantically replays every complete
   record at its historical time. Clean EOF and corrupt input are ineligible.
2. If only trailer bytes are missing, the checker can reconstruct the
   checksum and validate the entire effect. For an incomplete header or
   payload supply a possible complete format-1 record matching **every**
   observed byte. It must satisfy the chain, time, size and semantic rules,
   including admission and target liveness. Without this evidence the
   review fails closed. The candidate is discarded and never written.
3. Review holds both locks and preserves `original.aof` and `original.meta`
   as exclusive, synchronized, byte-checked copies. Budget disk space for
   the full pair. Obtain explicit operator approval for the review ID,
   database ID, validated boundary, tail length and CRC returned by
   `evidence`. Dropping the review leaves the source untouched. The API
   supplies no operator authentication or command-line tool.
4. Only on approval pass that evidence to `authorize_truncation`. It
   repeats validation, checks file identities and compares the preserved
   bytes again. It truncates exactly at the verified end, synchronizes,
   replays from the beginning, publishes the recovery barrier and closes.
   Reopen separately. On failure after truncation keep the original pair
   and service stopped pending review. Never retry blindly.

[Owner tests](../src/persistence/owner/tests.rs) and
[repair tests](../src/persistence/owner/tests/repair.rs) use real private
directories and injected write outcomes, failures and clocks. They cover
a separate lock contender and interrupted application. They do not simulate
power loss, prove stable hardware flushes or qualify production deployment.
The file-owner fixture defaults to /tmp; set
`FERRITE_TEST_EXT4_ROOT` to an absolute directory on supported ext4 when
/tmp is unsuitable. CI provisions a disposable ext4 loopback mount and
runs the entire Rust suite with file-owner fixtures directed to that
mount without relaxing production checks or skipping filesystem tests.

## File ownership and writes

Require exclusive locking, stable file and directory synchronization and
atomic same-directory replacement. Reject unsupported environments when
AOF is requested. Do not fall back to an empty or in-memory server.

1. Validate mode, explicit initialization versus reopening, absolute data
   directory, explicit durability policy, positive bounds and checked buffer
   sizes before allocation or bind. Require a private service-owned directory
   (0700), safe ancestors and service-owned single-link regular files (0600).
   Resolve relative to verified directory handles, reject symlink traversal,
   special files and unsafe ownership or permissions. Create exclusively
   with restrictive permissions from the outset. Verify opened descriptors.
   Never truncate on open. See Linux [open(2)](https://man7.org/linux/man-pages/man2/open.2.html).
2. Acquire a nonblocking exclusive process lock on a stable lock file before
   inspecting the pair. Hold through recovery, serving and final close.
   Reject a second owner. Require exclusive operational control too. External
   writers, renames and live file copies are unsupported. Treat the AOF and
   metadata as one backup unit. The AOF contains plaintext user data.
   Report static categories, offsets and sequences only, never payloads,
   credentials, paths from untrusted input or raw record bytes.
3. Initialize only in a new location empty except for the lock file. Generate
   the ID from OS randomness. Write and synchronize the prologue and its
   directory entry, then install initial metadata. Missing, empty, mismatched
   or partial existing pairs fail reopen. Never infer first use from absence.
4. To publish metadata, write a new exclusive temporary file in that
   directory, synchronize it, atomically replace the metadata name and
   synchronize the directory before proceeding. Never overwrite the only
   good copy in place. On reopen use only the installed name. A leftover
   temporary file cannot authorize recovery. Validate its type and owner,
   and remove only a recognized stale temporary under lock after validating
   the installed pair. See [rename(2)](https://man7.org/linux/man-pages/man2/rename.2.html)
   and [fsync(2)](https://man7.org/linux/man-pages/man2/fsync.2.html).

Use one regular append descriptor and a checked expected end offset.
Write directly from the bounded serialized buffer. A positive short
[write(2)](https://man7.org/linux/man-pages/man2/write.2.html) advances only
by its reported count. Retry only the remaining bytes, including after
a documented no-progress interruption. Zero progress on nonempty input,
unexpected length, quota or space exhaustion, I/O error or unknown progress
is fatal. Stop appending, suppress success and preserve evidence. Never
rewind, skip bytes or truncate a live writer's file. A failed call can leave
an absent, partial or complete record. Only recovery decides what survived.

## Durability policies

Use successful full-file synchronization (Linux fsync equivalent, including
required file metadata) for an AOF barrier. Then durably publish the covered
prefix in the metadata file. Only after both succeed advance the reported
synchronized sequence. No other append can race the barrier. Neither queue
acceptance, serialization, buffered flush, successful write nor closing the
file establishes this barrier.

| Policy | Earliest release of a mutation success | Synchronization and possible loss |
| --- | --- | --- |
| `always` | Complete append, application, successful barrier through this sequence | One barrier per accepted mutation before admitting the next turn. Failure withholds success and stops service. |
| `everysec` | Complete append and application | Schedule a barrier one monotonic second after the first dirty append following a clean state. Wake even when idle. Later appends do not reset the deadline. Run when due before the next turn, coalesce missed ticks and cover the current end. |
| `never` | Complete append and application | No scheduled, per-mutation or shutdown AOF barrier. Rely on OS writeback for the dirty suffix. Initialization, recovery, repair and clock metadata synchronization still apply. |

Reads, no-ops and rejections require no mutation barrier. They must respect
the floor rule. Under the latter two policies acknowledged changes since
the last successful barrier can be lost. Scheduling, stalls and delayed
writeback preclude a one-second loss bound. A later sync error is fatal
even if earlier replies have left. An unsynchronized delete, overwrite or
renewal can disappear on crash, exposing an earlier version if still live
under the recovered floor. This is suffix loss, distinct from expiry
reversal within the surviving history.

All policies depend on OS error reporting, filesystem ordering, honest
device flushes and power-loss behavior of caches and hardware. Torn or
reordered writes can cause corruption and refusal to start. Even `always`
cannot guarantee survival of faulty storage, media loss or restored stale
files. A process kill does not simulate loss of the OS page cache.

## Startup and recovery

### Identify the valid prefix

Start the supervised owner before binding. Hold the lock and fix the file
extent. Validate the entire prologue and exact metadata file first. Stream
from offset 24 with one bounded record buffer and a private empty store.
Track the next sequence, last T, predecessor CRC and end of the last
fully validated and replayed record. At the metadata sequence require
that exact offset and CRC, including the sequence-zero case. A shortfall
or mismatch in the synchronized prefix is fatal under every policy.

| Observation at the next boundary | Required action |
| --- | --- |
| EOF exactly at the boundary | Clean end only if the synchronized prefix was verified. |
| Complete header and declared body plus trailer | Validate header, bounds, sequence, time, both CRCs, exact canonical RESP and semantic transition. Advance only on success. Any failure, even on the final record, stops startup without truncation. |
| EOF within the next header | A possible incomplete tail only if every available byte agrees with a possible next header, including fixed fields, ranges and available CRC bytes. |
| Valid header, EOF inside declared payload or trailer | A possible incomplete tail only if the available payload can still form a legal record of exactly N bytes. Check all available framing, lengths, opcode, semantics and any available trailer CRC bytes. |
| Bad prefix, impossible completion, invalid header length or CRC, unexpected bytes, read error or extent change | Fatal. Never scan forward for magic or treat an I/O error as EOF. |

Loop on short reads. Require true EOF at the measured end. Incomplete
candidates must start **at or beyond** the verified synchronized end and
follow an otherwise wholly valid prefix. A corrupt length cannot by itself
authorize shortening the file. If the validator cannot establish a proper
prefix, fail closed.

**No silent or automatic truncation.** An unwritten suffix and certain
corruptions can look identical. Report the last good offset and refuse
service on a candidate tail by default. Permit only an explicit offline
repair decision for that exact database ID, verified prefix and observed
tail after preserving the original pair. Under exclusive ownership repeat
validation and confirm unchanged bytes, truncate precisely to the last good
offset, synchronize the file, revalidate from the beginning and establish
the recovery barrier before any append. Failure leaves service stopped.
Never repair a malformed complete record this way. General salvage tooling,
compaction and rotation are outside v1.

### Replay without resurrection

Apply complete records in sequence, including valid records beyond the
synchronized marker. Never rerun the network command, consult the restart
clock for intermediate decisions, add relative seconds to restart time,
replay an old cleanup against a replacement or run background maintenance.
Validate liveness at **record T**. The saved floor bounds T from above.
It must not substitute for T during replay.

Keep one latest version per retained key and bounded expiration links.
AOF size and historical key count cannot set the memory budget. Recompute
checked charges under the configured ceilings for every transition.
If a SET would exceed either limit, first sweep private volatile entries
with D **strictly below that record's T**, recompute presence and charges,
then retry the calculation before allocating the insertion. Fail startup
on remaining excess, overflow or allocation failure. No live eviction,
partial exposure or retry with relaxed limits. Lower limits can therefore
prevent reopening even if the final state would fit.

This works because every unlogged reclamation before a later SET had a
sample greater than the removed deadline. The later T is at least that
sample. Such a version cannot legally be renewed at T or later. A sweep
can drop other already dead versions too. After sweeping, every remaining
live version was charged at runtime. A replacement of a swept key becomes
an insertion with the same resulting charge. For example, a single slot
can hold A, expire, be reclaimed and then hold B without requiring two
replay slots. A pressure sweep may visit every volatile resident per SET.
Space stays bounded by the configured store plus one plan and record,
with the usual map high-water and allocator caveats.

For a different case, SET A, assign D1 = 3000, renew at T = 3000 to
D2 = 5000, then restart at 4000. Dropping A at the first deadline using
4000 loses the successful renewal. Replay retains it through equality,
installs D2 and exposes it with 1000 ms remaining. A subsequent SET clears
D2 and a subsequent DEL removes the version it follows.

### Publish once

1. After full validation require a valid fresh Unix millisecond reading,
   including on an empty database. Fail before bind on an unavailable,
   pre-epoch or unrepresentable source. Seed effective time with the
   maximum of the saved floor and this reading. A rollback freezes time
   at the saved maximum until the wall clock catches up. Never guess a
   missing floor. A forward leap may expire many keys permanently.
2. Discard final versions only where D is strictly less than this effective
   time. Rebuild lists and resident, payload and volatile totals in the
   private store. Verify routing, both ceilings, reciprocal links and exact counts.
   Fresh shard counts and hash seeds must not change logical results.
3. Synchronize the verified AOF end and install metadata covering that end
   and the new floor, including for `never`. Resume at the next sequence.
   Only now signal readiness, bind, start maintenance and serve. Failures
   discard the private store. Repeated recovery of the same prefix at the
   same effective time must produce the same logical state.

## M4E runtime integration

The executable reads three [configuration overrides](../src/config.rs)
after validating the bind address and shard count. Leave **all three**
absent for the shared in-memory store. Set all three to enable the AOF.

| Variable | Required value |
| --- | --- |
| `FERRITE_AOF_MODE` | `initialize` for an empty private directory or `reopen` for an existing pair |
| `FERRITE_AOF_DIR` | Absolute path to an existing service-owned 0700 directory in the [supported environment](#supported-environment) |
| `FERRITE_AOF_POLICY` | `always`, `everysec` or `never` |

Partial configuration, unknown modes or policies, unsupported platforms and
failed recovery stop startup. Initialization can create a valid database
even if a subsequent bind fails. Inspect the directory and use `reopen`
for a valid existing pair. Never treat a startup failure as authority to
delete or reinitialize files.

[Startup](../src/main.rs) registers signals first. The [persistent server](../src/server/persistent.rs)
waits for a one-shot readiness notification before bind. A scoped, dedicated
thread constructs and exclusively owns the file owner. A blocking-pool
supervisor waits on a separate condition variable and joins that thread.
The async parent initiates drain even when dropped. The supervisor retains
join responsibility independently of the parent. No Tokio worker waits
synchronously for file operations or thread exit.

The [runtime queue](../src/persistence/runtime.rs) uses a semaphore and
a preallocated FIFO. Insertion and stop share one mutex. No I/O or await
holds that mutex. A handler suspended before insertion holds at most one
decoded request. After insertion the owner completes the turn even if the
one-shot reply receiver disappears. The listener and handlers observe a
shared stop notification. An owner error or unwind closes admission,
discards queued requests and terminates service. A storage rejection
returns its existing static response. Lost connections leave outcomes
uncertain even after graceful shutdown.

The owner wakes for submissions, stop, the first dirty sync deadline or
the next 10 ms maintenance cycle. It checks for due synchronization and
maintenance before another command. Maintenance schedules from completion.
Drain skips new maintenance while retaining policy barriers. Recovery
reports progress on reads and honors stop at safe boundaries. A started
initialization or metadata replacement can finish before stop takes effect.
The watchdog tracks completed file stages, partial writes, recovery reads
and completed turns. Idle time ends at the next scheduled deadline or
first insertion. New arrivals do not extend an active deadline. Watchdog
or drain expiry forces process exit with status 1 and requires recovery.

[Runtime regressions](../src/persistence/runtime/tests.rs) control handoff,
application failure, scheduling and watchdog deadlines. [Executable tests](../tests/server_runtime/persistent.rs)
use loopback sockets, actual signals and private ext4 fixtures. These tests
exercise normal signals and fatal exits. The [M4F checkpoints](../src/persistence/owner/tests/crash.rs)
run only in test builds. They stop a child during a TCP turn or clock-floor
update, then verify the surviving pair. Separate executable tests model
suffix loss and corruption on offline copies. Process termination leaves
the OS page cache available. Neither method qualifies hardware durability.

## Supervision and shutdown

M7E distinguishes fatal service failure from actual owner failure. Listener
or handler invariant failure cuts off insertion and signals all sessions
before joining handlers. A healthy owner retains its FIFO obligations and
checked close under the existing absolute drain deadline even when the
executable returns failure. Owner failure still discards unstarted turns
and requires recovery. See the [runtime lifecycle contract](RELIABILITY.md#runtime-lifecycle-contract).


Register shutdown signals before recovery. The executable must supervise
owner readiness, progress, failure and exit alongside signals and the
listener. A stop during recovery prevents bind and discards private state
at the next safe boundary. Use a bounded control path independent
of data permits. On signal, parent loss or listener exit, close submission
and wake waiters, stop maintenance and close the listener. Cancel handler
I/O and retain the existing grace and abort/join rules. Drain already
handed-off turns in order even if every receiver disappeared. On healthy
drain finish the final dirty `everysec` barrier, verify `always` coverage
and respect `never`. Check reported close errors, release the lock last
and join the owner outside runtime workers before reporting clean shutdown.

A writer panic, unexpected channel loss, lost lock, failed barrier or
ambiguous append closes admission **and reads**. Notify the supervisor,
close connections, discard unstarted work, preserve files and exit nonzero.
Do not restart a writer in place. Already released replies cannot be
recalled. A failed per-client reply send alone is harmless. Monitor disk
headroom externally. File growth and startup scan time have no fixed bound.
ENOSPC can affect even a floor update.

Use a provisional monotonic 10 s no-progress watchdog and a 10 s total owner drain
deadline, independent of socket timeouts. Watch pending work, active turns,
recovery and due barriers even when no client remains. Count only actual
progress such as completed stages, records or bytes transferred. Exclude
idle waiting. On expiry close service and treat forced process termination as
a crash with unknown outcome. Never detach a possibly writing worker and
reopen its file. A blocked kernel call may outlast any deadline or signal.
No bounded physical exit or final sync is promised in that case.

## Future eviction

Expiration has a monotone time proof. Sampled LRU has none. Before enabling
eviction, extend and version the format to encode the exact chosen victims
and dependent write in **one** bounded, integrity-checked atomic record.
Select and validate distinct current victims under the same owner, prepare
all releases, allocations and the resulting admission before logging.
Reject or defer the whole plan if it cannot fit. No victim may disappear
for a rejected write. Apply and replay those precise removals and installation
together in sequence without resampling or consulting access history.
Independent evictions also require ordered explicit records. Format 1
rejects unknown forms. No eviction is introduced here.

### M6 format extension

[ADR-008](adr/008-memory-accounting-and-eviction.md) and the
[accepted M6 contract](MEMORY.md#durable-transition) address this obligation.
Format 2 uses distinct prologue, metadata and record magic and retains the
M4 CRC chain, sizes and prefix rules. Its closed EVICTSET effect contains
1–16 distinct live victims and the dependent SET in one record. An expired
resident selected for physical reclamation retains the D < T time proof.
The owner prepares all resources before append and applies the exact effect
without resampling. Replay uses recorded T and victim keys independent of
routing, configured live policy or access history. Explicit v2 selection is
required for persistent sampled LRU, with no implicit migration. V1 remains
the legacy default. See [format, replay and repair](MEMORY.md#format-2-and-recovery)
and [configuration](MEMORY.md#configuration-and-public-interfaces) for the
proposed details, including version-aware partial tails, historical admission,
and unchanged durability boundaries. M4's accepted contract remains in
force and ENG-001 remains closed within M4.

M6C implements the structural portion of format 2. Library callers select
`Format::V1` or `Format::V2` explicitly for the `*_versioned` codec APIs.
`Prologue`, `Metadata` and `RecordHeader` retain their existing fields.
Their version-aware methods select the magic and compute the corresponding CRC.
`VersionedEffect::Legacy` wraps the three existing effects and
`VersionedEffect::EvictSet` holds 1–16 victims, the target and the value.
The record encoder validates the full canonical payload before reserving
output; the streaming scanner validates the header CRC before allocating
according to its length. The scanner uses bounded argument references,
rejects known duplicate keys even with incomplete terminators, and checks
exact declared wire-size feasibility, including the final value's decimal
width gaps. It verifies the version, predecessor, time, synchronized
boundary and every available checksum byte. A structurally possible tail
is diagnostic only.

M6C passed independent engineering review and GitHub Actions #62 at
`7495add9e1741dd32e35cdc42909d69732147cab`. M6D implements private
composite preparation and consuming application, plus read-only streaming
semantic recovery through `validate_replay_versioned`. The historical
scanner uses the explicit selected format. A composite record validates
all recorded victims at its timestamp, including equality, and releases
their exact charges across the current routing. Admission may sweep
strictly expired residents and retry with recomputed target residency.
Sampling and recency remain inactive until clean EOF. The saved floor and
fresh restart time then filter expiration, reconcile charges and rebuild
required indexes. A malformed record, invalid history, incomplete tail,
reportable allocation failure or unavailable restart clock discards the
private state.

M6E integrates both formats through the existing owner. The format is fixed
for the owner lifetime and repair approval. Initialization, reopen, durable
append and every metadata publication use the selected magic and CRC.
Format 2 SET prepares the composite before append, then follows the same
application and acknowledgement sequence as legacy mutations. The offline
repair review checks the selected format and candidate semantic history,
and preserves the original pair. M6E passed independent review and CI #64.
The [M6F integrated verification](milestones/M6-ACCEPTANCE.md) covers both
formats and all durability policies. Independent review and CI #65 passed.
M6 is functionally accepted within the defined memory and persistence contracts.

## Failure state matrix

For each independent fault start from a verified prefix P and inject
one candidate M. Assume P was synchronized unless the row says otherwise.
“Stop” means no further service and mandatory recovery. Recovery outcomes
refer to surviving bytes under the checks above, never to an inferred
client receipt.

| Controlled boundary | Running state and reply | Restart oracle |
| --- | --- | --- |
| Queue full, sender dropped before insertion | Backpressure, then release permit. No turn or success. | P |
| Syntax, arithmetic, admission or reported preparation failure | No M, unchanged values, deadlines and charges. Static rejection if healthy. Floor may advance. | P with saved floor |
| Receiver lost after handoff, including before append | Process normally. Drop undeliverable result. | Same as with receiver present |
| Crash before first record byte | No M or success. | P, possibly a newer floor |
| Short positive write or interrupted call with known zero progress | Continue from exact offset. No application or success yet. | If killed here, P or tail rules |
| Zero write, ENOSPC, quota, EIO or ambiguous append outcome | Stop. No normal rejection or success, no speculative rollback or second append. | P if absent, review partial tail, replay complete valid M, refuse corruption |
| Complete append, crash before or during application | M owed. No observer or success. | Replay surviving complete M once. Unsynchronized loss or damage follows prefix rules. |
| Application invariant fails or owner dies | Stop even if memory partly changed. No leaking partial state. | Discard RAM and recover as for crash |
| Applied, before required `always` barrier or barrier fails | No success. Stop on failure. Preserve M. | Valid M can survive without acknowledgement |
| Clock metadata update fails | Stop before releasing dependent result. If before append, no M. | Require a valid installed pair covering every surviving T |
| `everysec` barrier fails after replies | Stop. Prior acknowledgements stand. | Validate covered prefix and any surviving suffix, which may lack acknowledged M |
| `never` or `everysec` crash after success before barrier | Applied and possibly delivered. | Same suffix risk, including loss of a DEL |
| Barrier complete, crash before release or during socket write | M covered, reply absent or partial. | Require M under stated storage assumptions |
| Client disconnect, encoder failure or response timeout after application | No undo. Skip pipeline remainder on connection failure. | Apply policy for M regardless of delivery |
| Bad file identity, malformed complete record, unsafe recovery time, replay limit or allocation failure | Refuse to bind. Discard private state. | Preserve evidence, fail until resolved |
| Shutdown deadline or worker stall | Stop, no clean shutdown claim. | Treat as crash at last observed boundary |

## Deterministic acceptance plan

The full matrix spans multiple increments. Use an independent
sequential model of residents, live versions, floors and accepted records.
Capture decisions, written bytes, barrier coverage, applications, result
release and socket observations separately. Control interleavings with
manual polls, barriers and injected clocks. Bound every wait. Never infer
order from elapsed sleeps. Exercise each matrix row, including repeated
reopen after failure.

| Suite | Required checks |
| --- | --- |
| Codec and valid prefix | Independent golden bytes for prologue, all operations, metadata and CRCs. Empty and binary payloads, maximum bulk, frame and batch, one over each limit. Fragment reads and writes at every byte of small fixtures. Cut each record at every offset, including trailer and header. Verify last good offset, repair eligibility, idempotent restart and no append behind a tail. |
| Corruption | Flip bits in every field, inflate N, change versions, splice, duplicate, reorder and drop records. Recompute CRCs for bad RESP, nested or extra frames, bad arity, duplicate DEL, impossible renewal, decreasing T, wrong predecessor, sequence and offset overflow. Test final and interior failures, truncation inside the covered prefix and read error versus EOF. Assert unchanged files and no listener. |
| Storage and concurrency | On 1, 3, 16 and 64 shards including index 63, pause after decision, append and application. Compete for last slot and bytes. Race overwrite, renewal, reversed duplicate DEL, maintenance, GET, weighted EXISTS and both DBSIZE paths. No later turn passes a paused one. Compare replies, snapshots, file order and independently reconstructed charges and ring links. |
| Preparation | Inject failure at each map reserve, key/value copy, link preparation, buffer and encoding boundary. Check limit precedence, unchanged old D, no sequence consumption and subsequent progress for recoverable errors. Audit that application has no fallible reservation or hidden first clone allocation. Test forced fatal interruption separately. |
| Clock and replay | Cover D−1, D, D+1, TTL ties, shortened and extended deadlines, SET clearing D, immediate removal, append crossing both deadlines, failure and signed limits. Rewind after a read-only miss and after cleanup, crash at each metadata replacement step, reopen twice, test unavailable and forward-jumping clocks. Replay many more historical keys than slots, byte pressure and changed topology. |
| Files and policy | Script short counts, interruptions, zero, ENOSPC, EIO, delayed sync and lost completion. Inject file, rename, directory sync, close and repair faults. Advance monotonic time under idle and saturated traffic. Assert the exact success boundary per mode, no timer reset on continuous writes and no further service on fatal error. Reject unsafe paths, wrong modes, mismatched pairs and a second process. |
| Cancellation and lifecycle | Saturate all permits, drop before and after handoff, signal at every boundary, close channels, fail bind and panic or stall the owner. Verify permit release, no detached writer, graceful or failed drain and watchdog behavior. Use real loopback pipelines with disconnects, partial replies, shutdown and reconnect. Check static diagnostics for data leakage. |
| Crash and durability | Kill a child at instrumented barriers and reopen actual files. Separately model loss of all or part of the unsynchronized suffix, torn bytes and a preserved synchronized prefix. Compare each recovered state with the model. Record filesystem and hardware assumptions separately from simulated faults. |

## Review and implementation sequence

**M4A through M4F gates satisfied. M4 is functionally accepted.**
The following dependency order governs separate implementation increments.
Each needs explicit authorization, repository verification, documented
results, independent review and green CI before acceptance.

| Increment | Dependency and gate |
| --- | --- |
| M4B · Format and prefix validation | After architecture approval, freeze byte fixtures and bounded parsing first. Pass codec, structural corruption and structural tail tests without serving or repairing files. |
| M4C · Storage transition plans | Use B's effect limits. Prove exclusive preparation, allocation safety, synchronous application, semantic validation and bounded private replay against the model. Preserve all disabled-mode behavior. |
| M4D · File owner and recovery | Combine B and C. Prove exclusive initialization, prefix and floor publication, write and sync failure handling, restart, repair restrictions and policy timing with injected and real files before network exposure. |
| M4E · Runtime integration | Only after D, connect validated opt-in configuration, bounded submission, maintenance, cancellation, supervision and shutdown. Pass loopback ordering, overload and process lifecycle tests in every mode. |
| M4F · Integrated acceptance | Repeat the full fault matrix across the integrated executable, reconcile model and disk results, document operational recovery, limitations and actual evidence. Keep broader M7 fault campaigns separate. |

### Remaining implementation questions

- Measure the cost of serializing store reads and writes and synchronizing
  metadata on advancing time samples. Queue depth and watchdog values
  remain provisional engineering bounds. Performance tuning requires evidence.
- Qualify actual ext4 mount, device flush and power-loss behavior before
  deployment. Review each additional filesystem or platform independently.
- The offline API requires a trusted caller to obtain operator authorization.
  A lost metadata file, a bad forward clock jump or rollback of the entire
  pair needs operational handling beyond automatic replay.
- Can the deployment sustain indefinite file growth and potentially slow
  pressure sweeps? Establish disk monitoring and backup procedures before
  deployment. No rotation, compaction or release readiness is implied.
