# M4 integrated persistence verification

**M4 is functionally accepted.** M4F passed independent engineering
review and [GitHub Actions run #48](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50484187931)
at revision `4f33febbbb1bde732079d49848c3adeb872bc8f4`,
identified by the `m4-functional-baseline` tag. ENG-001 implementation
closure is complete within the accepted persistence contract. This record
covers local verification on 2026-12-19. The independent review verified
patch identities, test-only checkpoints and all 17 Python self-tests in
both modes; CI independently passed all 291 default Rust tests. Hardware
power-loss durability and production readiness are not established.

The review found coverage gaps around process death inside a turn, crash
during read-only clock publication, loss of acknowledged records, and
admission while draining handed-off work. Five new tests address those gaps and verify the
default in-memory path. No production defect was demonstrated. Production
behavior, public interfaces, dependencies, filesystem checks and CI
configuration are unchanged.

## Entry and accepted revisions

At entry the index and worktree were clean on `m4/persistence`. HEAD,
`origin/m4/persistence` and the live branch returned by `git ls-remote`
agreed at M4E. Both annotated tag objects and peeled commits agreed
locally and remotely. The accepted commit identities follow.

| Checkpoint | Revision | Scope |
| --- | --- | --- |
| [M2](M2-ACCEPTANCE.md) · `m2-functional-baseline` | `0e6d5e2806be757d7288cc1ae6f7df31086f86d7` | Command and storage baseline |
| [M3](M3-ACCEPTANCE.md) · `m3-functional-baseline` | `7a0fafbaf546cdca7d5f881565f1068166f464aa` | Concurrency and expiration baseline |
| M4A | `7295d7ca253d19cf8d71193af7cabdbb22eee612` | [Ordering and admission decision](../adr/006-persistence-ordering.md) |
| M4B | `310c3b0c9fc3e8321bd5bd9c096880bbecfcdec4` | Format 1 and structural validation |
| M4C | `4e8dcf6b7d9442b4f8303475e9f8d89a7cbac432` | Prepared storage effects and semantic replay |
| M4D | `6fd33993db86654ff8962f9b740b0636e32b0520` | File ownership, barriers, recovery and repair |
| M4D CI | `3913d1f711c1d55d6a6f28d5a550151141312321` | Disposable ext4 test mount, green run #46 |
| M4E | `031debfea0b3fa222672174312431d612b7d9d27` | Supervised persistent runtime, green run #47 and 286 default tests |
| M4F | `4f33febbbb1bde732079d49848c3adeb872bc8f4` | Integrated acceptance, green run #48 and 291 default tests |

## End-to-end audit

1. [Startup](../../src/main.rs) validates loopback, limits and overrides.
   All three AOF settings absent select the existing shared store.
   Main registers signals before recovery. [Persistent startup](../../src/server/persistent.rs)
   waits for the owner to finish private recovery before bind.
2. The [connection](../../src/server/connection.rs) decodes bounded binary
   frames, [parses](../../src/command/mod.rs) one command at a time and
   awaits its response before processing another. PING, ECHO and parser
   errors stay local. Seven store commands enter the [FIFO](../../src/persistence/runtime.rs).
   Its 16 permits include executing work. Stop and insertion share a mutex.
   Before insertion a cancelled waiter has no effect. After insertion the
   owner retains responsibility even when the reply path disappears.
3. The [executor](../../src/command/executor.rs) bounds key batches before
   mutation. [Exclusive preparation](../../src/storage/exclusive.rs)
   fixes liveness, admission, reservations, effects, neighbor edits, counts
   and the result. No storage guard crosses disk I/O. The [journal](../../src/persistence/owner.rs)
   checks sequence and extent, encodes, durably advances time if needed,
   writes the complete record and synchronously applies the plan once.
   Rejections, reads and pure reclamation consume no sequence.
4. Complete append creates a completion obligation. Fatal uncertainty
   stops service and requires private recovery. Policy governs release
   to the reply slot. Encoding, writing and client receipt are separate
   events. Missing replies leave outcomes uncertain. Blind retries can
   change the outcome.
5. The [scanner](../../src/persistence/prefix.rs) checks identity, lengths,
   canonical framing, CRCs, the chain, sequence, time and covered end.
   [Replay](../../src/storage/exclusive/recovery.rs) applies every complete
   valid effect at its recorded time, including surviving dirty records.
   Under pressure it can reclaim versions strictly expired at that time.
   Only at clean EOF does a fresh valid clock reading combine with the
   saved floor for final filtering, ring reconstruction and charge checks.
   Every policy publishes a recovery barrier before readiness.

| Policy | Earliest mutation success after append and application | Remaining exposure |
| --- | --- | --- |
| `always` | Full file sync and durable metadata publication through the record | Failed barriers suppress success. A complete unacknowledged record may survive. |
| `everysec` | Before the scheduled barrier | The first dirty append starts a monotonic one-second timer. Later writes do not reset it. Idle wakeup and healthy final drain synchronize dirty data. Stalls can extend the loss window indefinitely. |
| `never` | Without a mutation barrier | No scheduled or shutdown AOF sync. Acknowledged changes can disappear with an unsynchronized suffix. |

An advancing clock floor requires synchronized metadata under every
policy, even on a read or maintenance visit. This alone does not advance
the covered AOF end. A restored older version after loss of a delete can
be visible only if still live under the recovered floor.

## Fault matrix and observations

The [acceptance matrix](../PERSISTENCE.md#deterministic-acceptance-plan)
uses complementary layers. The default run re-executed the accepted tests.
The following observations distinguish process death, deterministic
injection and offline changes to copied files.

### Process termination

The new [child tests](../../src/persistence/owner/tests/crash.rs) use the
library test binary with the existing test-only owner checkpoints. The TCP
child runs the actual persistent server, listener, handler, queue and
file owner. The clock child calls the file owner directly with a manual
clock. The parent waits for a checkpoint message or a complete socket
reply, sends SIGKILL, verifies signal termination and reaps the child.
Timeouts bound the waits. The production executable has no checkpoint
controls.

- **Eleven TCP cases.** Start from one synchronized SET. A payload-limit
  rejection returns the static error. The following binary SET must take
  sequence 2. Before append it left zero candidate bytes. An injected
  short write followed by a kill left 37 of 64 bytes. Startup refused the
  tail. A complete witness, separate preserved pair and explicit approval
  allowed truncation to sequence 1. Both original files were checked
  byte for byte. Clean outcomes were reopened twice.
- A kill at `Apply` left all 64 bytes before application. Death after
  application or before the `always` sync also left a complete record.
  Each replay recovered both keys with five charged bytes and no duplicate
  sequence. The socket returned no success at any pre-release stop.
  At the release checkpoint and after receipt of OK, `always` covered
  sequence 2. Both other policies still covered sequence 1. The child
  froze scheduling time at append to exclude a racing `everysec` timer.
- **Five floor cases.** A version assigned at 1000 ms had deadline 3000.
  A read at 3001 triggered publication. Kills before temporary write,
  temporary sync and rename left floor 1000. A kill after rename before
  directory sync, or before result release, left 3001 installed on this
  running host. Two reopens at clock 1 used only the installed floor.
  The earlier floor retained 2000 ms and charges (1, 2, 1). The later floor
  removed the version and all charges. The log stayed identical. Stale
  temporaries never supplied time.
- **One ordinary executable kill.** The [runtime regression](../../tests/server_runtime/persistent.rs)
  established two covered records with `always`, reopened with `never`,
  received SET and DEL success, observed absence and size over TCP, then
  killed the server. Both dirty records were present and the marker still
  covered sequence 2. This exercises the normal binary without hooks.

### Offline storage-loss model

The tests edited only separate copies to model missing or damaged data.
Removing the delivered SET in each TCP policy case permitted recovery
at sequence 1 for `everysec` and `never`. The `always` marker made that
same shortfall fatal.

For the ordinary executable, a flat ordered map applied the expected SET,
absolute deadline, second SET and reduced duplicate DEL in request order.
The test checked each decoded effect and sequence, derived the deadline
from the record time plus 3,600,000 ms and recomputed charges from rows.
For each surviving boundary, semantic validation checked all three totals
and two executable restarts checked both values, live DBSIZE, the
synchronized sequence and unchanged AOF bytes.

| Surviving sequence | Visible versions | Residents | Key and value bytes | Volatile |
| ---: | --- | ---: | ---: | ---: |
| 2 | Original volatile key | 1 | 5 | 1 |
| 3 | Original key and new permanent key | 2 | 7 | 1 |
| 4 | New permanent key only | 1 | 2 | 0 |

A shortfall inside the covered prefix, missing final trailer byte, corrupt
interior record and corrupt complete final record each failed before bind
under both `never` and `always`. Both files remained byte-identical to the
respective input. Losing a whole unsynchronized DEL can expose a prior
version. A malformed complete DEL must instead stop recovery.

### Controlled schedules and injected failures

| Boundary | Evidence and oracle |
| --- | --- |
| Codec, truncation and corruption | [Codec tests](../../src/persistence/tests.rs) check golden bytes, CRC vectors, binary and size limits, interrupted reads, every cut of small suffixes, bit flips, reordering, impossible prefixes and checksum-valid invalid effects. [Replay tests](../../src/storage/exclusive/tests/replay_tests.rs) check semantic failures, exact prior boundaries, clock failure and bounded historical pressure. |
| Preparation, timing and accounting | [Storage tests](../../src/storage/exclusive/tests.rs) inject reservation and link failures and cross deadlines after decision. The [independent model](../../src/storage/exclusive/tests/model.rs) compares effects, visibility, charges, placement and reciprocal links on 1, 3, 16 and 64 shards including index 63. It covers renewal at equality, rollback, replacements, duplicate batches and changed routing. |
| FIFO, capacity and drain | The new [paused mutation test](../../src/persistence/runtime/tests.rs) runs three pauses on each of four shard counts. Before append, before application and after application it drops the first receiver and queues 12 followers before drain. The test checks FIFO order, entry and byte rejection order, GET, renewal, both DBSIZE paths, weighted EXISTS and reversed duplicate DEL. Only six effects appear in order. All permits return. |
| Backpressure and cancellation | Existing runtime tests saturate all 16 permits, cancel before insertion, race a reserved permit with cutoff, lose a sender and abandon handed-off replies. [Loopback tests](../../tests/server_runtime/persistent.rs) cover eight concurrent clients, pipelines, reconnection and real signals. [Shared transport tests](../../tests/tcp_connection.rs) cover partial writes, timeout, cancellation and skipped pipeline suffixes. |
| Append, sync and failure | [Owner tests](../../src/persistence/owner/tests.rs) script short counts, interruption, zero, quota, space and I/O errors, lost completion, encoding, publication and close failures. Owner and queue tests cover mid-application unwind, suppression of success on failed required sync, failed dirty drain after reply, idle and saturated deadlines and disposal of unstarted work. |
| Supervision, locks and startup | Runtime tests force expired watchdog and drain timestamps in children, cancel recovery and check priority of due work. [Server tests](../../src/server/persistent.rs) cover parent loss and signal priority. Executable and owner tests cover competing processes, altered locks, unsafe paths, missing pairs, bind failure, failed recovery and fatal exit. |
| Repair | [Repair tests](../../src/persistence/owner/tests/repair.rs) refuse wrong or stale approval, changed copies, invalid witnesses, covered damage and semantic corruption. Injected preservation, truncation and synchronization failures retain evidence and yield no serving handle. |
| Disabled mode | The new default restart test starts two ordinary processes in the same empty directory without AOF overrides. The first reads its write. The second observes null and zero size. Neither leaves database files. |

## Local verification and inventory

Linux 6.8.0-149-generic x86-64, Intel Core i5-13500H, Rust and Cargo
1.100.1, Python 3.10.12. The authorized test environment used local
ext4 with `rw,relatime,errors=remount-ro` and `FERRITE_TEST_EXT4_ROOT=/tmp`.
The original sandbox denied DNS for GitHub and local socket writes for
the first Python run. Authorized reruns succeeded. The failed Python
log is retained. No filesystem check or test was bypassed.

| Command | Result |
| --- | --- |
| `cargo fmt --all` and `cargo fmt --all --check` | Passed |
| `cargo check --locked --all-targets` | Passed |
| `cargo test --locked` | 291 passed, zero failed or ignored |
| `cargo test --locked --example exp002` | 23 passed |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo build --locked --release` | Passed |
| `python3 -B -m unittest discover -s tests/differential -v` | 17 passed |
| `python3 -OB -m unittest discover -s tests/differential -v` | Same 17 passed |
| `git diff --check` | Passed |

The before and after `cargo test --locked -- --list` inventories contain
distinct names. Set comparison found zero removals and five additions.
The final list matches the passing test names. The evidence file
`results.log` identifies every addition by its full test name.

| Suite | M4E | M4F |
| --- | ---: | ---: |
| Library | 230 | 233 |
| Executable unit | 7 | 7 |
| Runtime integration | 22 | 24 |
| TCP integration | 27 | 27 |
| Doc tests | 0 | 0 |
| **Default Rust** | **286** | **291** |

There are **331 unique tests** across default Rust, the separate example
and the differential self-tests. Optimized Python, focused reruns, child
invocations and parameter combinations repeat test names. The Redis
campaign cases below are counted separately.

## Redis 6.0.16 correctness

The [accepted procedure](../../tests/differential/README.md) used the
Ubuntu 6.0.16 split-package symlink, build `d6ed09173b889769`. Both package
hashes matched the reference. The parent supplied an invalid inherited
shard selector. The unchanged runners removed it. The default campaigns
ran without AOF overrides. For the additional checks, the external
`persistent.py` adapter supplied a fresh private ext4 directory and explicit
initialization policy per FerriteKV child. It verified database creation
and the shutdown marker. The reference remained persistence-disabled.
Comparisons cover command semantics only.

| Campaign | Runs | Exact A | Arity B | Intentional C | Bracketed T | D / E | Clean child exits |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| M2 default | 3 | 3164 | 10 | 2 | 0 | 0 / 0 | 8 |
| M2 persistent | 1 per policy | 3164 | 10 | 2 | 0 | 0 / 0 | 8 |
| M3 default | 1 | 50 | 5 | 0 | 7 | 0 / 0 | 2 |
| M3 persistent | 1 per policy | 50 | 5 | 0 | 7 | 0 / 0 | 2 |

Counts are per run. All six M2 reports matched byte for byte, including
workload and final-state digests and sizes 18, 10 and 7. All four M3
runs passed the independent monotonic TTL brackets. SET NX and TYPE
remain intentional differences. Arity wording is server-specific.
Exact live DBSIZE can differ from Redis during deferred expiry. Deterministic
FerriteKV tests cover rollback, signed overflow and exact millisecond
edges outside the differential oracle.

## Evidence identity

Private directory `~/Developer/ferrite-evidence/m4f-verification.cCUOnCQK/`.
It contains baseline and remote refs, inventories, source snapshots,
commands, harnesses, build and test logs, focused traces, raw JSON,
binary hashes and the review patch. Run `sha256sum -c SHA256SUMS` and
`sha256sum -c FINAL-SHA256SUMS` there. The second manifest covers the
first and the final review materials. Reports identify M4E HEAD and the
actual tested executable. The working-tree tests are separately identified.
These hashes give local provenance without source-to-binary attestation.

| Artifact | SHA-256 |
| --- | --- |
| Release FerriteKV | `335ab763892b4ea4b16c9763731b7b81c566910227609b159c53397b0424cd37` |
| Redis symlink target | `863e4221e24830415c0e1d052a254e0bdb57a61425d9dcbd5f1b71997dfecd1a` |
| Each M2 JSON report | `7cbddb9ecd49cc83910f0ee68b2c80d510f20b727d348bde2e2ae5805f6099bc` |
| Default expiration JSON | `cc3c24bebcf3039016f71ef1b1f56bffbd05e126c1b64375de68d7c2b6719075` |
| `tests.patch` | `de8aa394836866b62ba927036ac0695e4c31844781f61177a50e117ad276028a` |
| `SHA256SUMS` | `4c7aacb7ec300d21a49b1a3c3dbfbe3a6d16af2e6c1237137ac5f9f210fc4303` |

## Operations and open risks

- Use the [supported GNU/Linux local ext4 environment](../PERSISTENCE.md#supported-environment)
  with trusted procfs, normal journaling, safe ancestors, exclusive account
  control, a private 0700 directory and regular single-link 0600 files.
  Advisory locking cannot defend against external modification. The AOF
  is plaintext and CRCs provide no authentication.
- Initialize only an empty installation. After a failure stop all owners,
  preserve the matching pair and lock file, check disk space and clock,
  resolve the cause and use `reopen`. An unavailable recovery clock,
  missing metadata, mismatched identity, historical capacity violation or
  complete corruption blocks service. Preserve evidence for investigation
  or restore a trusted consistent backup. Never splice, skip or reset.
- Only a proven incomplete suffix beyond a verified prefix qualifies for
  [offline review](../PERSISTENCE.md#offline-repair-procedure). Use a
  separate empty private directory for synchronized original copies.
  Supply a matching complete witness for incomplete headers or payloads.
  A trusted caller must obtain explicit operator approval for the exact
  review evidence before truncation. Revalidate, synchronize and reopen
  separately. No repair CLI or automatic salvage exists.
- AOF growth and recovery time are unbounded. Monitor disk headroom and
  budget for backups and repair. Full disks can stop reads too. A forward
  clock jump may permanently expire versions. Rollback can prolong TTLs.
  A stalled kernel operation can outlast the watchdog. A forced exit
  requires recovery. The single owner can delay unrelated clients.
- SIGKILL leaves the OS page cache intact. No device flush, controller
  cache, torn-sector or power-loss guarantee was established. Even
  `always` depends on honest storage. There is no one-second loss bound.
  Finite schedules, injected errors and modeled cuts cannot exhaust all
  hardware faults, allocation failures or interleavings. M7 remains separate.
- EXP-002 remains outstanding with historical **FAIL**. Primary execution
  and public primary reporting remain disabled. No readiness rehearsal,
  benchmark, M5 work, compaction or rotation was performed.

M4 functional acceptance is complete. Further implementation requires
separate milestone authorization. All remaining risks and research
obligations above remain explicit.
