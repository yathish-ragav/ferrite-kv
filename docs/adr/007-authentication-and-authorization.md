# ADR-007 — Authentication and authorization

**M5A accepted** at `c104f65abbc794d611070b32611910af2db6b0f3`
with CI #52. **M5B accepted** at `c0ad8f3b44fd5efab9a397a8971d92ebfd0ffeab`
with CI #53 and 321 tests. **M5C accepted** at
`30dc1522a50430e9865f87e8571fb484c92c586a` with CI #54 and 326 tests.
**M5D accepted** at `7bf3088380cde76dde99f31872c8a5d8f9155bf9` with CI #55
and 342 tests. [M5E integrated verification](../milestones/M5-ACCEPTANCE.md)
passed independent engineering review and CI #56 with 344 default Rust tests.
M5 is functionally accepted. The [security contract](../SECURITY.md) defines the wire behavior,
limits, operator obligations and tests. The
[roadmap](../ROADMAP.md#m5-security-gates) separates approval of the design
from permission to implement later increments.

## Decision

Give each server one immutable startup policy and each connection its own
authentication state. Put the sole TCP authorization decision in
[`connection::serve`](../../src/server/connection.rs), after bounded framing
and before general command parsing, execution or queue admission. In required
mode permit only AUTH and QUIT until the connection proves possession of
the password. A successful login grants the entire supported command set
on that connection. There are no users, roles or exceptions for local peers.

## Why this boundary

The M4 merge at `0c8a6c17224c859d29ae87d77af77c9b50869baa` has two
startup paths and one ordered request loop.

| Existing path | Constraint on M5 |
| --- | --- |
| [Main](../../src/main.rs) reads [configuration](../../src/config.rs), registers signals and constructs the shared store or calls [persistent startup](../../src/server/persistent.rs). | Finish security validation before either branch. Persistent startup can create a lock, initialize a database or publish recovery metadata before bind. A check solely in the listener is too late. |
| [Listener](../../src/server/listener.rs) validates configuration in `bind` and `run`. The historical M4 `run` enforces actual loopback using `local_addr()`. A permit precedes accept and stays with the task. | Check the actual socket before announcing readiness or accepting, including supplied listeners. The public generic callback cannot guarantee authentication. Keep that path loopback-only. |
| Both handlers enter `handle` and `serve`. The [decoder](../../src/protocol/decoder.rs) copies bulk payloads even while assembling a request. [Command parsing](../../src/command/mod.rs) consumes it and can fail before dispatch. | Share the gate across both handlers. Classify only complete frames. A decoder rule cannot decide session permissions. Parsing every command first would leak unsupported names and argument rules through errors. |
| The [memory executor](../../src/command/executor.rs) handles PING and ECHO itself. [Queue::execute](../../src/persistence/runtime.rs) checks serving state and answers both locally before acquiring a permit for the other seven commands. | Gating the store misses echoes. Gating only the public executor misses persistent traffic. Gating inside the owner lets unauthorized work compete for 16 permits and potentially publish time even on a read. |
| The handler awaits one result and one [encoded](../../src/protocol/encoder.rs) write before the next decode. The outer biased select can drop the loop. | No preauthorization of a batch, speculative execution, concurrent verification job or detached response. Keep the existing stop checks, write backpressure and terminal close path. |

## Implementation boundaries for review

- **Configuration** supplies a validated, opaque policy. Keep secrets out
  of `ServerConfig` (public fields, Clone and Debug) and `PersistenceConfig`.
  Pass a shared policy handle only to the serving side. The owner currently
  receives a clone of `ServerConfig`. It must never receive credentials.
- **Command** owns a separate, closed classification for connection commands
  and their static replies. Recognize AUTH and QUIT by whole ASCII name
  before the gate decides whether to allow any other form. Parse metadata
  only on an allowed connection. Delegate remaining authorized requests to
  the existing `Command::parse`. Keep the public nine-variant enum, parser
  and executor usable unchanged. In particular the direct parser still
  rejects AUTH. Never construct a storage command containing AUTH arguments.
- **Server** owns state transitions, limits and the close decision. Ensure
  only an explicit authorized result can reach the existing `Database`
  match. No default allow for new pre-login commands. Build metadata from
  constants and one immutable AOF-enabled bit. Stop takes priority over
  local replies too. Protocol owns framing and encoding only.
- **Entry points** keep the existing generic listener and persistent
  runner loopback-only. The public `handle_connection` accepts an already
  connected stream and currently relies on its caller for admission.
  Keep its signature for disabled mode and reject a non-loopback local
  endpoint or lookup failure there. Add policy-aware entry points for the
  executable as needed across the crate boundary. Couple validation, bind
  and handler construction so an externally eligible listener cannot be
  paired with an arbitrary callback or disabled policy. Direct store,
  owner and custom library calls remain trusted capabilities.

## M5D serving decision

The executable parses the exposure switch separately from configuration limits,
loads the credential and completes assignment preflight before either backend.
`ServerConfig::validate` and existing configuration parsers retain the
loopback-only policy. The immutable security policy carries the exact opt-in
and credential. `BoundListener` owns the internally created socket, validated
configuration, policy and actual endpoint. Its fixed memory and persistent
handlers share the same accept loop and session gate. Public generic callbacks
and connected-stream handlers retain loopback checks. The persistent owner
receives only storage configuration, and recovery readiness precedes bind.

Repeat interface validation immediately after bind and before accept entry.
Match the actual endpoint against the requested endpoint and recheck accepted
stream endpoints. No raw socket or callback injection API is exposed by
`BoundListener`. Preflight or actual-address failure exits without accepting;
a started owner is drained and joined, retaining valid recovered files.
The [approved dependency decision](../SECURITY.md#m5d-dependency-decision)
uses safe nix interface enumeration on GNU/Linux. Across IPv4 broadcast-capable
interfaces, including down interfaces, it excludes explicit broadcasts and,
through /30, calculated broadcasts and subnet identifiers. M5E closes a gap when an address assigned on one
interface is the subnet identifier on another. Interface snapshots leave
routing, firewall, plaintext transport and distributed guessing risks with the
operator. No external deployment has been qualified.

## Alternatives and costs

| Choice | Rationale and alternatives considered |
| --- | --- |
| One private file with a fixed-width generated password | Avoid secrets in process arguments and inherited server environment. An inherited descriptor would complicate launcher ownership. A file requires trusted permissions, local provisioning and restart for rotation. Its fixed public width supports common text clients and equal-length comparison. It excludes arbitrary existing passwords. |
| Keep the configured bytes in one private allocation | No per-request file access or extra retained copies. A slow password hash would need a bounded CPU queue, cancellation policy and separate review. This design requires a random machine secret. It provides no protection from process-memory or secret-file disclosure. |
| Reviewed equality primitive | Prefer the safe API of [subtle](https://docs.rs/subtle/latest/subtle/trait.ConstantTimeEq.html) for equal-size inputs over ordinary equality, a handwritten loop or a general crypto stack. The dependency proposal for subtle 2.6.1 with default features disabled has independent approval. See the [recorded decision](../SECURITY.md#m5b-dependency-decision) for the exact approved call path and residual limitations. |
| Per-handler state and counters | A flag on the shared store or owner would authenticate unrelated clients. Peer-address caches conflate clients and need eviction. Fixed counters and a monotonic deadline need no shared registry. Reconnects bypass local budgets, so operators still need network controls. |
| One gate before routing | Separate checks in two executors can drift. A local typed path avoids changing the persistent command vocabulary. Keeping the public parser unchanged means embedders must deliberately select secure serving. |
| Loopback by default, restricted external opt-in | Password presence alone cannot establish a safe network. Wildcards widen exposure when interfaces change. An explicit private address, separate switch and verified actual endpoint narrow operator mistakes. Remaining loopback-only is the fallback if review cannot establish safe deployment. |

## Invariants retained

[ADR-001](001-command-boundaries.md) and [ADR-002](002-binary-ownership.md)
still govern ordinary commands and payloads. No storage guard or queue
permit is needed to authenticate. [Shared storage](003-shared-storage.md),
[ascending shard order and accounting last](004-command-atomicity.md),
[both admission checks](005-storage-admission.md) and
[expiration decisions](../EXPIRATION.md#time-and-visibility) stay intact.
Dropping a lock waiter cancels the shared operation. Applied changes survive
a lost reply.

[ADR-006](006-persistence-ordering.md) still transfers responsibility at
successful FIFO insertion. Only the owner prepares, appends, applies and
releases results under the selected policy. No authentication, denial or
metadata operation creates a turn, clock observation, AOF effect or sequence
number. Recovery uses the closed format-1 parser independently of today's
password. Rotation cannot invalidate prior data or revoke work already
handed off. Verify these claims with the
[regression matrix](../SECURITY.md#deterministic-regression-matrix).
