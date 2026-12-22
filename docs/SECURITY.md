# FerriteKV Security

**M5A accepted at `c104f65abbc794d611070b32611910af2db6b0f3` with CI #52.
M5B loopback authentication accepted at `c0ad8f3b44fd5efab9a397a8971d92ebfd0ffeab`
with CI #53 and 321 passing default Rust tests. M5C operational metadata
accepted at `30dc1522a50430e9865f87e8571fb484c92c586a` with CI #54 and
326 default Rust tests. M5D accepted at `7bf3088380cde76dde99f31872c8a5d8f9155bf9`
with CI #55 and 342 default Rust tests.** [M5E integrated verification](milestones/M5-ACCEPTANCE.md)
passed independent engineering review and CI #56 with 344 default Rust tests.
M5 is functionally accepted. This document retains the normative M5 contract.
[ADR-007](adr/007-authentication-and-authorization.md) explains the choices.
[M5 gates](ROADMAP.md#m5-security-gates) require separate approval for later
increments. The accepted M4 binary provides no protection from a password
setting.

## Accepted M4 behavior

The following network, file and resource constraints describe the
[accepted baseline](milestones/M4-ACCEPTANCE.md). The proposal below
preserves them except where it explicitly tightens limits or describes
a separately gated future bind policy.

### Network

- The default bind address is `127.0.0.1:6379`. The optional
  `FERRITE_BIND_ADDR` override accepts IPv4 and IPv6 loopback socket
  addresses, including port zero. Invalid and non-loopback values fail
  startup with a nonzero exit status.
- M4 validates the configured address before binding and the actual
  socket at accept-loop entry. Local processes can connect without credentials and
  can read, overwrite or delete any key in the shared database.
- TLS is outside v1 scope.

### Persistence files

The [M4D file owner](PERSISTENCE.md#m4d-file-owner) requires a private
directory and exclusive operational control. Use a dedicated service
account. Anyone with access to its files can read plaintext values.
Protect the offline preservation directory as carefully as the database.
Advisory locking coordinates cooperating owners. It cannot prevent an
external process with sufficient privileges from modifying files or
replacing directories. CRCs detect many accidental errors and provide
no authentication. Enabling the AOF makes unauthenticated local client
writes persist across restarts. Protect access to the host accordingly.

## Resource Limits

The server must enforce limits for incoming frames, bulk strings,
array elements, connections, buffers and relevant queues.

Timeouts and backpressure must be implemented where appropriate.

The RESP2 connection handler reads at most 8 KiB at a time, further capped
by the remaining space within the decoder's 2 MiB frame limit. The decoder
retains incomplete frame bytes and consumes complete frames individually.
The input backing allocation is capped at the frame limit, with temporary
overlap during growth. The decoder copies argument payloads within the
frame limit. Response encoding uses the encoder's 2 MiB wire limit and
bounded temporary storage. The handler keeps one response buffer and lets
the operating system apply socket backpressure.

The idle, frame assembly and response write timeouts default to 300, 15
and 15 seconds, respectively. Timeouts close the connection. Terminal
framing errors may receive a bounded static error before closure. The
handler closes the socket when shutdown is signalled or the watch channel
closes, including during a partially completed response write.

SIGINT and SIGTERM on Unix, or Ctrl+C on Windows, notify the listener
and handlers through shared shutdown state. The server closes its
listening socket before draining active connection handlers. After the
configured grace period, it requests cancellation of remaining handlers
and waits for their tasks to exit. Cancellation depends on cooperative
asynchronous handlers yielding to Tokio. A blocking handler can delay
shutdown indefinitely. Essential handler or listener failure stops admission
and active sessions. Healthy persistent owners finish their handed-off turns
under the accepted drain bound even when the service exits unsuccessfully.
An actual owner failure uses fatal disposal.

### Library commands and storage

Each store independently caps resident entries (default 100,000) and the sum
of key and value lengths (default 64 MiB). An empty pair consumes an entry.
SET copies visible bytes into store-owned buffers so even tiny slices of
large caller allocations cannot pin those allocations in the map.
Replacements reuse the stored key. Capacity errors contain no input bytes.

Both ceilings include expired entries until removal or replacement.
The volatile count tracks residents with deadlines. Expiration links share
stored key backing and add metadata outside the logical payload charge.
Without a maintenance driver, expired residents remain charged until
foreground removal or replacement. With volatile entries, DBSIZE can
lock all shards and traverse all volatile residents, delaying other commands.
EXPIRE validates full signed integer syntax before storage, which checks
positive deadline arithmetic before mutation. Integer and clock errors are
static. A failed clock reading can prolong visibility at the last effective
time and rejects new positive expiration assignments.

Executable maintenance attempts at most eight shards, eight accounting
locks and eight clock samples per cycle. It inspects at most four candidates
per shard, 32 total, and removes at most 32 residents. It follows volatile
links without scanning spare map capacity. These bounds limit structural
work. Hashing, collisions, deallocation and scheduling can still delay
other commands and shutdown. Persistent contention or clock failure can
leave capacity occupied indefinitely. The executable coalesces clock
failures from commands and maintenance into one flag. After releasing all
guards it reports a static warning at most once per minute, retaining the
flag between eligible checks.

SET retains one shard through preparation and the final admission check.
Different shards can prepare copies concurrently, including writes that
ultimately lose a race for capacity. The following bounds describe visible
bytes in those copies.

- For a store with S shards and payload limit P, at most S SETs can hold
  their respective shards in preparation or waiting to commit. Each passed
  initial admission, so each can prepare at most P visible bytes. S times P
  is a conservative allowance for these copies in addition to committed
  data. At the defaults this allowance alone is 1 GiB for library calls.
- With only TCP writers and C admitted connections, at most min(S, C)
  such copies coexist. Each new pair fits within a 2 MiB request frame
  and a replacement copies at most one 1 MiB bulk value. At the defaults,
  16 times 2 MiB gives a conservative 32 MiB allowance for TCP preparation.

Neither estimate bounds RSS. Callers can retain immutable GET snapshots
after overwrite or deletion. Each shard can retain its own high-water
map capacity, even after deletion or a failed SET. Bucket growth,
allocator overhead, decoded inputs, TCP buffers, connection tasks and
runtime allocations are separate. DEL and EXISTS futures carry space for
64 optional guards regardless of the argument count. These slots also
contribute to the size of enclosing command and connection futures.

Fallible reservations cover the shard vector, map growth and payload
buffers. A reported reservation failure leaves logical state intact.
The tests do not inject allocator failures. Other allocations can still
terminate the process on exhaustion.

`command::execute` validates command semantics independently of TCP. Direct
library callers must bound argument counts, key and value sizes, per-command
work, concurrent waits and retained replies. A `PING` or `ECHO` reply retains
the caller's original message backing allocation. Routing, hashing, copying
and processing multi-key lists run synchronously. Large inputs can delay
other operations and cooperative shutdown. TCP bounds each request and admits
at most one operation per connection at a time (256 connections by
default). Shutdown cancels queued waiters. Storage releases all guards
before encoding and writing. The server validates both positive storage
limits before bind. The validated shard count is fixed at construction
and ranges from 1 through 64. On executable startup, an invalid
`FERRITE_SHARD_COUNT`, including a non-Unicode value, produces a static
configuration error without echoing the value and exits with status 1
before store allocation or network binding. Embedders supplying a store
to the handler must construct it with the intended topology and limits. See
[response sizing](PROTOCOL.md#tcp-response-limits-eng-010).

#### M6 resource limits

The [M6 contract](MEMORY.md#accounting-model) defines nominal resident
accounting and an optional inclusive memory ceiling alongside exact entry
and payload limits. M6B implements the ceiling in storage constructors
with minimum 256 bytes, preserving the exact entry and payload checks.
The internally enabled index reserves capacity before insertion; the first
shared key-handle clone may still allocate under the locked Bytes version. Its estimate includes occupied sampling metadata but
excludes retained snapshots, spare capacity, temporary preparation and
allocator overhead. Sampled LRU bounds foreground candidate probes and
removals, with the same networking and owner queue limits. All new startup
settings must pass validation after existing security preflight and before
allocation, AOF startup or bind. Authorized ordinary SET is the only client
operation that can initiate eviction. Authentication, metadata responses,
command descriptors and connection-local authorization precedence retain
the M5 contract. Format selection and replay preserve M4's fail-closed
behavior. M6D exposes validated sampled LRU for direct library storage
use and read-only versioned replay. Its canonical SET and composite sizing
checks enforce the 1 MiB bulk and 2 MiB record payload limits before any
victim removal. Expected size and capacity failures use static storage
errors. M6E validates the explicit memory settings after security preflight and
before backend construction. The executable defaults to noeviction, no
approximate ceiling and format 1. The [M6F integrated verification](milestones/M6-ACCEPTANCE.md)
repeats the M5 client fixture and checks authenticated sampled LRU, startup
precedence and static errors through the existing deterministic suite.

### Persistence

[Opt-in persistence](PERSISTENCE.md#m4e-runtime-integration) requires
explicit startup mode, directory and durability policy. Failed recovery
prevents bind. Incomplete tails require separate offline review. The
single owner holds at most 16 queued or executing requests (32 MiB of
visible request bytes) and prepares one mutation at a time. Budget for
one decoded request per waiting connection, replies, retained snapshots,
record scratch and map capacity separately. File growth is unbounded.
Disk exhaustion can stop reads as well as writes because even a read
may require a durable clock-floor update. A watchdog shutdown is a crash
with unknown outcome.

## Threat model

Protect the password and candidates, authorization state, binary keys
and values, deadlines and charges, AOF order and covered prefix, clock
floor, backups and repair evidence. Availability assets include listener
slots, CPU, buffers, locks, FIFO capacity, disk space and shutdown progress.

Trust the operator to provision the intended binary, launcher, environment,
private files, network isolation and backups. Trust the service account,
kernel, filesystem, clock assumptions, build chain and reviewed dependencies
within their documented limits. Trusted embedders can call library APIs
directly. Treat every TCP peer, including localhost, every RESP byte and
every supplied credential as untrusted. Treat startup inputs and stored
records as fallible even where ownership is trusted.

| Boundary and threat | Required control | Residual exposure |
| --- | --- | --- |
| Local process, forwarded port or remote peer → listener | Default loopback, explicit policy for both requested and actual sockets, bounded admission. Require authentication on every socket in required mode. | Local users share all data in disabled mode. Proxies, container port publication and tunnels can defeat address assumptions. |
| Network observer or active intermediary → credentials and data | Isolate the entire path. Use a trusted encrypted tunnel when crossing an untrusted segment. | Plain TCP exposes reusable credentials, commands and replies to interception, modification and replay. No server identity, channel integrity or TLS in v1. |
| Guessing client → authentication | Generated high-entropy secret, timing-resistant equality, fixed attempt and time budgets. | Reconnect and distributed attempts bypass per-socket counts. A stolen password grants all permissions. No per-user revocation or audit attribution. |
| Slow, malformed or flooding peer → decoder, handler and writer | Bound admission, front frame, timers, reply sizes and in-flight work. Close terminal streams without resynchronization. | Many connections, kernel backlog, repeated handshakes, allocator pressure and scheduling can still exhaust resources. |
| Unauthorized or pipelined command → local dispatch, shared executor or persistent FIFO | Check every frame at one gate, including unknown names, echoes, metadata and reads. Never reserve a backend resource on denial. | Authorized peers can saturate the FIFO, fill logical capacity, force expensive snapshots, grow the AOF or delete all keys. |
| Operator error or local file attacker → startup and recovery | Validate security before persistent side effects. Require private files, exclusive operation, format validation and explicit offline repair. | A malicious service UID, root, compromised launcher or substituted valid file pair can bypass controls. No authenticated storage, encryption at rest or rollback protection against a privileged attacker. |
| Credentials or payloads → errors, tracing, formatting, tests and crash artifacts | Restrict diagnostics and metadata to fixed fields. Redact before formatting. Minimize secret lifetime. | Memory inspection, swap, core dumps, client history and operator mistakes remain risks. |
| Disconnect, stop or owner fault → in-flight work | Preserve ordered writes, cancellation boundaries, fail-stop behavior and recovery. | Replies can disappear after application. Storage stalls can outlast a shutdown deadline. |
| Malicious or defective dependency → process | Review locked source, features, build scripts, unsafe use and advisories. Keep FerriteKV free of unsafe Rust. | Safe Rust and passing CI cannot establish dependency integrity, timing properties or application security. |

## Proposed M5 contract

M5A through M5D are accepted, including startup security, framing,
authorization, AUTH, QUIT, operational metadata and restricted exposure.
This contract governs the accepted M5 implementation.

The requirements below apply to the executable and its secure serving
path. With the password disabled, retain the nine existing commands,
their errors and ordinary unauthenticated loopback behavior. With a
password required, grant access only on a successful AUTH on that socket.
Both modes support the connection commands specified below. Do not
infer authentication from IP, previous sockets, selected backend or the
presence of a password in a client tool.

### Startup and credential ownership

1. Read the existing bind, shard, resource and AOF settings and the new
   settings once. Preserve bind syntax and existing override precedence
   where independent of security. Validate the combined policy before
   store construction, owner or queue startup, lock creation, initialization,
   replay, metadata updates or binding. Never fall back to weaker settings.
2. The only server secret source is `FERRITE_PASSWORD_FILE`. **Absent**
   selects disabled mode on loopback. **Present** requires a valid file,
   including when bound to loopback. Reject empty values, unreadable files,
   unsupported platforms and a literal `FERRITE_PASSWORD` override even
   if the file is also set. No default password, command-line secret,
   generated fallback, live reload or CONFIG mutation. A launcher must
   enforce presence when local authentication is intended. Omitting the
   setting entirely still selects compatibility mode.
3. Initially support file loading on GNU/Linux with the existing safe
   descriptor APIs. Require an absolute native path (non-UTF-8 names
   allowed), no NUL or parent traversal, in a separate private directory
   outside the AOF and repair trees. Require trusted local storage and
   exclusive operational control. Reject overlap with the configured AOF
   directory before opening an owner. Check resolved directory identities
   along the walk, including aliases. Operators must exclude bind-mount
   aliases and concurrent changes. No repair directory is configured at
   runtime.
4. Walk from root relative to verified descriptors, no symlinks at any
   component. Use the [M4 ancestor rules](PERSISTENCE.md#supported-environment),
   service-owned 0700 parent and service-owned single-link regular 0600
   file. Inspect without following links, open read-only with no-follow,
   close-on-exec, nonblocking and no controlling terminal, verify type,
   permissions, device and inode on the opened handle against the entry.
   Reject special files, changed identity or inconsistent size. Use bounded
   reads through EOF, at most 65 bytes including the excess probe, handling
   short and interrupted reads. Close before serving. No file creation,
   chmod or repair. Use a blocking startup context for filesystem work.
   See [Linux open semantics](https://man7.org/linux/man-pages/man2/open.2.html).
5. Require **exactly 64 bytes** matching ASCII `[0-9a-f]{64}`, the lowercase
   hex representation of 32 independently generated random bytes from an
   OS cryptographic generator. Compare those 64 bytes literally. No hex
   decoding, trimming, newline, BOM, case folding or Unicode conversion.
   Reject invalid length or alphabet at startup. Syntax cannot establish
   randomness. Do not use a human password, reused value or example string.
   This fixed width follows the size of the default
   [Redis generated password](https://redis.io/docs/latest/commands/acl-genpass/).
6. Keep one private, immutable fixed-width secret shared by reference
   across handlers of that server. No global, public byte accessor,
   by-value cloning, serialization, owner copy or retained candidate.
   Drop loader scratch promptly, candidate handles before any await after
   classification, and the secret when the final serving reference drops.
   Restart with a safely replaced file to rotate and close old sessions.
   Raw bytes can persist in the read chunk, decoder copies, consumed
   buffer capacity, freed memory and OS buffers. Drop does not guarantee
   zeroization, especially on abort. Restrict dumps, debugging and swap.
7. Security configuration failures exit 1 with the fixed diagnostic
   `FerriteKV: configuration error: invalid security configuration`
   (one line). Never include underlying path, OS error detail, bytes,
   lengths or environment values. Preserve existing static errors for
   unrelated invalid settings. Register shutdown signals before recovery.
   An observed signal prevents serving. The read-only loader cannot construct
   a store, start an owner or bind a listener. The executable retains its
   blocking join for the current shutdown grace duration (default 10 s) and
   disposes its result before returning. If the deadline expires, terminate
   with status 1 before runtime teardown. Without a signal a stalled loader
   leaves service unready, requiring external startup supervision.

#### Provisioning and operation

Use a dedicated service-owned 0700 directory outside the AOF and offline
repair trees. Provision a service-owned single-link 0600 file with 32 random
bytes from an OS cryptographic generator encoded as exactly 64 lowercase
hex characters and no trailing newline. Set `FERRITE_PASSWORD_FILE` to
its absolute native path and restart to rotate it. Keep the launcher
configured to require that setting whenever authentication is expected.
The loader opens read-only and does not change the credential file or
directory. It does not initiate a persistence owner while validating the file.
Clients use password-only RESP2 AUTH on each new socket. Keep credentials
out of shell history, process arguments, application data and diagnostics.

### Binding policy

M5B and M5C kept all server listeners loopback-only and rejected the exposure
switch. M5D implements the accepted executable policy below. Continue
accepting numeric socket addresses only.
Treat the IP family literally. Loopback means IPv4 127/8 or IPv6 `::1`.

| Requested address | `FERRITE_ALLOW_EXTERNAL` | Password file | Result |
| --- | --- | --- | --- |
| Absent (default `127.0.0.1:6379`) or explicit loopback, including port 0 | Absent | Absent or valid | Allow disabled or required mode respectively |
| Explicit local unicast in `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16` or `fc00::/7`, fixed nonzero port | Exactly ASCII `1` | Valid | Allow required mode on a deliberately isolated network |
| Any other combination | Any | Any | Reject |

Reject a present switch with any other spelling, including empty or
non-Unicode, and reject a redundant opt-in on loopback. Reject wildcard,
multicast, broadcast, public, IPv4-mapped IPv6 and scoped external
addresses. Verify external unicast assignment against local interfaces
before owner startup and at the actual socket check. Reject ambiguous
or unavailable interface information. Never infer trust from private
numbering. Operators must restrict source networks, rate
limit and firewall access before startup, prevent untrusted forwarding
and protect both ends of any tunnel. No direct internet exposure.
[Redis security guidance](https://redis.io/docs/latest/operate/oss_and_stack/management/security/)
also describes cleartext AUTH and the need for network isolation.

Validate the requested policy before any persistent work. Preserve private
recovery and owner readiness **before bind**. Immediately after bind and again
at accept-loop entry, check `local_addr()` against the same policy and
expected family, IP, scope and port. Only requested loopback port 0 may
resolve to a different, nonzero port. Reject lookup failure or mismatch,
drop the listener without accepting or announcing network readiness, drain and
join any owner and fail startup. The OS can have opened the socket before
the actual check. A bind or actual-address failure can leave a valid
initialized pair or updated recovery metadata. Preserve it and follow
[reopen rules](PERSISTENCE.md#m4e-runtime-integration). Never bind early
just to test the address or undo recovery. Public generic listeners retain
their configured and actual loopback checks. No opt-in for arbitrary
callbacks, legacy wrappers or a supplied external listener. Accepted stream
local endpoints must match the verified listening socket before dispatch.

### M5D dependency decision

On GNU/Linux only, retain nix 0.31.4 with default features disabled and
extend `dir`, `fs`, `user` with `net`. The approved resolved feature delta is
`net`, `socket`, `memoffset`. The only lockfile additions are the nix edge to
memoffset and these registry packages (both unyanked in the fetched index):

| Package | License | SHA-256 (archive and registry checksum) |
| --- | --- | --- |
| memoffset 0.9.1 | MIT | `488016bfae457b036d996092f6cb448677611ce4449e970ceaf42695203f218a` |
| autocfg 1.5.1 | Apache-2.0 OR MIT (MIT notice selected) | `f2032f911046de80f0a198e0901378627c33f59ea0ac00e363d481118bd70a53` |

The fetched archives match the approved identities. `cargo tree --locked -e
features` confirms memoffset's empty default feature and autocfg as its build
dependency only. The existing nix archive still matches its locked checksum.
See [third-party notices](../THIRD-PARTY-NOTICES.md). No new unsafe FerriteKV
code is needed. The existing M4D provenance record remains applicable.

The safe `getifaddrs` iterator owns and releases the libc list. Use typed
IPv4/IPv6 conversions, literal families and IPv6 scope IDs. Ignore absent and
unsupported address families as assignment evidence. Require exactly one
matching address before flag filtering, with `IFF_UP` and without
`IFF_LOOPBACK`. `IFF_RUNNING` is informational. Reject missing, wrong-family
or noncontiguous candidate masks, conflicting broadcast and point-to-point
flags and missing same-family point-to-point destinations. A destination
is never assignment evidence. Check explicit IPv4 broadcasts and calculated
broadcasts across broadcast-capable interfaces, including down interfaces.
Reject a matching subnet identifier on any IPv4 broadcast subnet through /30,
including a subnet on another interface. For /31 and /32 exclude explicit
broadcasts without inventing a calculated one.
Missing or malformed broadcast evidence fails closed. Reject enumeration
failures and nonzero scope on matching IPv6 assignments.

Interface enumeration is a snapshot, and its kernel calls may delay startup.
It cannot establish address-level readiness throughout serving, trusted routing,
firewall policy, tunnel integrity or source isolation. Require those controls
before external deployment. Authentication cannot provide confidentiality or
resistance to reconnect and distributed guessing. No external host interface
has been exposed for verification and no external deployment is qualified.

### Framing and pre-authentication limits

- Keep the [existing limits](PROTOCOL.md#frozen-decoder-limits) for
  disabled and authenticated sockets. While awaiting AUTH, reduce the
  decoder to **4096 wire bytes per frame and 1024 bytes per bulk**.
  Retain 64 arguments and 32-byte headers. Limit reads and input backing
  growth to the pending frame cap, including the initial allocation.
  The existing 8 KiB read scratch is separate. A maximum of 256 pending
  handlers therefore permits 1 MiB of input at these caps plus up to
  1 MiB of copied payloads, scratch, growth overlap and other overhead.
- Always decode exactly one front frame. Reject an excessive declaration
  before waiting for its payload. Check the encoded extent, never the
  sum of a valid frame and its coalesced suffix. On success switch to
  the ordinary decoder at a clean frame boundary, retaining unread bytes
  and their original first-byte time. A large authorized SET following
  AUTH in the same TCP send must work. Do not parse ahead.
- Start a **15 s absolute monotonic login deadline at accept** in required
  mode. Pass the accept timestamp into the task. Include scheduling,
  partial reads, retries, local processing
  and the successful AUTH write. Apply the earliest of this deadline and
  the existing idle, assembly and write deadlines. No activity resets
  it. Check expiry even with buffered frames and ready I/O. At equality
  timeout wins over progress. Shutdown or watch closure takes priority.
  Drop the deadline only after a complete success write. It does not
  limit a later authorized backend turn.
- No new tasks, waits for disk, queue reservations, per-IP maps or
  unbounded diagnostics for attempts. Keep one response in flight,
  the existing yield after 32 responses and the permit until handler
  exit. The limits bound work per pending connection. They do not reserve
  slots for legitimate users or guarantee real-time scheduling.

### Authorization and reply precedence

Every new connection starts **open** (disabled) or **pending** (required).
Only pending can become **authenticated**. Open and authenticated are
authorized. All state, counters and deadlines die with the socket.
Reconnect always starts fresh. Every frame takes the following path in
[`serve`](../src/server/connection.rs) before the memory or persistent
dispatch. Replies shown with a leading `+` or `-` are simple or error
lines respectively, each followed by one CRLF.

1. Stop, timeout, I/O or encoding failure ends service on the connection.
   EOF discards an incomplete tail. A malformed or over-limit front
   frame in any state gets at most `-ERR protocol error`, then close.
   No resynchronization, authentication check or processing of its suffix.
2. For a complete frame, recognize only exact whole command names using
   ASCII-insensitive byte comparison. Recognize AUTH and QUIT in all
   states and validate their arity first. Use
   `-ERR wrong number of arguments for AUTH` or
   `-ERR wrong number of arguments for QUIT` on mismatch.
   A malformed QUIT does not quit. A malformed AUTH counts as a failure
   in required mode.
3. **Pending permits only AUTH and QUIT.** For every other complete
   request return `-NOAUTH Authentication required.` before ordinary
   syntax, arity, integer, subcommand or unsupported-command errors.
   This includes an empty array, an empty or binary name, PING, ECHO,
   HELLO, INFO, COMMAND, CONFIG, misspelled AUTH and every store command.
4. When authorized, handle the metadata subset below locally. Delegate
   ordinary requests to the [existing parser](../src/command/mod.rs)
   and executor path. Preserve `-ERR empty request`, existing command
   errors and `-ERR unsupported command` for all other unknown names.
   Never interpolate name, argument or subcommand bytes.
5. Recheck stop before dispatch and output. Finish each bounded write
   before processing the next frame. A terminal result discards the
   suffix even if delivery fails. A normal command error permits the
   next frame unless a budget or terminal rule below applies.

### AUTH and QUIT

AUTH takes exactly **one** bulk password after the name. No username,
including `default`, and no ACL or HELLO login. QUIT takes zero arguments.
The table applies after framing and arity checks.

| State and request | Reply | Action |
| --- | --- | --- |
| Open, AUTH with any candidate | `-ERR AUTH called without a password set` | Remain open, no comparison or login counters |
| Pending, correct AUTH | `+OK` | Authorize this socket for the next frame after successful write |
| Pending, wrong AUTH | `-WRONGPASS invalid username-password pair` | Count failure and remain pending unless terminal |
| Authenticated, correct repeat AUTH | `+OK` | Remain authenticated |
| Authenticated, wrong repeat AUTH | `-WRONGPASS invalid username-password pair` | Revoke immediately and close after this reply |
| Any state, valid QUIT | `+OK` | Close only this connection after this reply |

A wrong-arity repeat AUTH on an authenticated socket also revokes and
closes after its arity error. In open mode an AUTH arity error leaves
the socket open. While pending, count every unsuccessful AUTH including
wrong arity toward **three failed attempts**. Count each pending
command error, including those AUTH failures, NOAUTH and QUIT arity errors, toward
**eight denied frames**. Start both counters at zero. At either threshold,
send that frame's usual error once under the remaining deadline, then
close. No extra rate-limit line, sleep, counter reset through another
command or processing of a buffered success. Retire both counters on
login. Failure handling in open mode never enables authentication.

Treat AUTH arguments as opaque bytes, including empty, NUL, CRLF and
invalid UTF-8. A complete, correctly shaped candidate of any length
other than 64 within the active decoder bounds gets the ordinary wrong
password result in required mode. Do no candidate-sized verification
allocation. Length is public. In required mode, for exactly 64 bytes perform one
full fixed-size comparison, even for non-hex input. Use a reviewed
constant-time equality primitive such as
[`subtle::ConstantTimeEq`](https://docs.rs/subtle/latest/subtle/trait.ConstantTimeEq.html)
on equal-size slices. Branch only on its final result. No ordinary
secret equality, prefix checks, custom cryptography or fallback. The
slice primitive can exit early for unequal lengths. This mitigates
content timing leakage without promising constant network latency or
immunity to compiler, platform or microarchitectural effects.

With a stable key, a pending pipeline of GET, wrong AUTH, SET, correct AUTH,
GET receives NOAUTH, WRONGPASS, NOAUTH, OK and the original GET result.
Only the last GET can reach a backend. A later failed repeat AUTH followed
by SET returns just the error and closes. A QUIT before AUTH similarly
prevents any buffered login. Fragmentation does not change these rules.

### Operational metadata

INFO, COMMAND and CONFIG GET require an authorized socket. Use
ASCII-insensitive whole-token comparisons for the listed keywords and
selectors. No patterns, dynamic registry, environment enumeration or
storage query. Legacy responses use only constants and the validated backend
selection. The explicit M7F reliability selector reads fixed aggregate runtime
observations. Unsupported forms return `-ERR unsupported command` and allow
the next frame, except for the explicit arity errors below.

| Request | Exact RESP2 result |
| --- | --- |
| `INFO server` | One bulk containing `# Server\r\nserver_name:ferrite-kv\r\n` |
| `INFO persistence` | One bulk containing `# Persistence\r\naof_enabled:0\r\n`, with `1` instead of `0` when AOF is enabled |
| `INFO` | One bulk containing the server block, one additional CRLF, then the persistence block |
| `INFO reliability` | One bulk with the 73 fixed fields of schema version 1 when a runtime metrics instance is present |
| `INFO` with more than one argument | `-ERR wrong number of arguments for INFO` |
| `CONFIG GET save` | Two bulks in order, `save` and the zero-length bulk (no snapshots) |
| `CONFIG GET appendonly` | Two bulks in order, `appendonly` and `no` in memory or `yes` for all three AOF policies |
| `CONFIG GET` with zero or multiple selectors | `-ERR wrong number of arguments for CONFIG` |
| `COMMAND` | One array of the 14 descriptors below, in table order |

In the table `\r\n` denotes the two CRLF bytes. Each CONFIG success
is a two-element array. Reject bare CONFIG, CONFIG SET, REWRITE, RESETSTAT,
HELP, unknown selectors including `requirepass`, wildcards, other INFO
sections and all COMMAND subcommands. Do not echo unsupported names,
generate an empty configuration dump or expose paths, credentials, lengths,
hashes, authentication state, host details, keys, values or mutable settings.
The AOF bit describes configuration only. It makes no health, sync or
durability claim.

Each COMMAND row is a seven-element array. Encode the lowercase name as
bulk, total arity as integer, flags as an array of simple strings, first
key, last key and step as three integers, and categories as an empty
array. A dash in the flags column means an empty array. Negative arity
is a minimum. The syntax limits above and in the
[protocol](PROTOCOL.md#supported-commands) still apply.

| Name | Arity | Flags | First | Last | Step |
| --- | ---: | --- | ---: | ---: | ---: |
| auth | 2 | no_auth | 0 | 0 | 0 |
| command | 1 | — | 0 | 0 | 0 |
| config | 3 | — | 0 | 0 | 0 |
| dbsize | 1 | readonly | 0 | 0 | 0 |
| del | -2 | write | 1 | -1 | 1 |
| echo | 2 | — | 0 | 0 | 0 |
| exists | -2 | readonly | 1 | -1 | 1 |
| expire | 3 | write | 1 | 1 | 1 |
| get | 2 | readonly | 1 | 1 | 1 |
| info | -1 | — | 0 | 0 | 0 |
| ping | -1 | — | 0 | 0 | 0 |
| quit | 1 | no_auth | 0 | 0 | 0 |
| set | 3 | write | 1 | 1 | 1 |
| ttl | 2 | readonly | 1 | 1 | 1 |

Including framing, COMMAND occupies 638 bytes, at most three array
levels and 14 elements in any array. Legacy INFO occupies at most 73 bytes,
CONFIG GET at most 30. All new line replies fit the existing 46-byte
static error budget. Use the existing transactional encoder, with
2 MiB, 1024 elements per array and eight levels as hard defaults.
No unbounded output based on client input.

M7F implements the explicit selector under the
[reliability contract](RELIABILITY.md#exposure-and-operator-boundary), with
independent engineering review completed. The authorized connection gate applies before
collection, including when the owner FIFO or storage locks are busy. Collection
uses aggregate fixed labels, no storage/clock/FIFO or file access and a hard
8192-byte response budget. Legacy entry points without runtime observations
continue to reject this selector. Recoverable formatting failure returns
`-ERR reliability metrics unavailable\r\n`.

### Execution and lifecycle

Only authorized ordinary commands enter `command::execute` or
`Queue::execute`. In persistent mode PING and ECHO retain the queue's
serving check and local response. Only SET, GET, DEL, EXISTS, DBSIZE,
EXPIRE and TTL can contend for a permit. No denial, AUTH, QUIT or
metadata operation may call either executor, reserve even a temporary
FIFO slot, acquire a shard, observe storage time or produce a file effect.
Use the existing watch and respect persistent stop for local responses.
Independent maintenance, dirty synchronization and recovery may still
change files.

Preserve [shared cancellation](ARCHITECTURE.md#in-memory-shutdown),
[expiration](EXPIRATION.md#time-and-visibility) and
[persistent handoff](PERSISTENCE.md#linearization-and-cancellation).
Cancellation before insertion releases admission. After insertion the
owner retains the turn even on disconnect. A closed socket cannot roll
back an application. Keep insertion and shutdown cutoff under the same
mutex, drain on healthy stop and discard unstarted work on fatal failure.
Respect the separate 10 s progress and total drain limits and join the
supervised owner. No new lock across I/O, owner command, replay opcode,
repair permission, acknowledgment or durability guarantee.

### Diagnostics and dependencies

- No credentials or raw traffic in logs, Display, Debug, tracing spans,
  errors, panic payloads, metrics, snapshots, child command lines, test
  reports or AOF effects. Never format a secret then redact the string.
  Exclude sensitive fields at construction. Use opaque types with no
  printable contents or a fixed redaction marker. Keep auth failures
  connection-local without per-attempt logging. Permit only static security
  categories and existing safe operational fields such as validated
  addresses, numeric limits and replay offsets.
- Decoder can hold a password in a **partial** frame. M5B replaces Debug
  implementations on Decoder, Request, Command and Response with fixed
  redaction summaries, including nested and alternate formatting. Never trace
  buffers or format client-derived errors. Review listener join errors, panic hooks, startup
  stderr and all log levels. Existing authorized ECHO, PING, GET and SET
  still transport arbitrary application bytes. Clients must never reuse
  a password as data. The guarantee covers information flowing from the
  auth path. Independent application data can contain the same bytes.
- [Cargo.toml](../Cargo.toml) uses bytes, Tokio, tracing, tracing-subscriber,
  GNU/Linux nix and the approved equality dependency described below.
  [CI](../.github/workflows/ci.yml) runs locked Rust checks and real ext4
  fixtures. It does not audit dependencies or prove side-channel resistance.

### M5B dependency decision

Independent engineering approval precedes M5B adoption of
`subtle = { version = "=2.6.1", default-features = false }`.
The resolved registry SHA-256 checksum is
`13c2bddecc57b384dee18652358fb23172facb8a2c51ccc10d74c157bdea3292`.
The lockfile adds only the FerriteKV dependency edge and the subtle package
record. No other version changes or transitive packages are required.
`cargo tree --locked -e features -i subtle` shows no subtle features enabled.
The crate has no build script. Tokio's existing `test-util` feature is enabled
only as a development dependency for deterministic monotonic-time tests.

The approved use is limited to the private credential type in
[`src/config/security.rs`](../src/config/security.rs). A public candidate
length check admits exactly 64 bytes to the equal-length slice
`ConstantTimeEq` primitive. Only its final Choice is converted to bool.
No candidate alphabet-dependent shortcut, hand-written comparator,
conditional selection or construction of arbitrary Choices is used.

- [Upstream issue #155](https://github.com/dalek-cryptography/subtle/issues/155)
  describes an invalid enum discriminant possible with arbitrary Choice
  construction and the `Ordering::conditional_select` implementation.
  Those APIs are outside the approved call path. The dependency still
  contains unsafe code and this restricted use does not establish global
  soundness of the crate.
- [Upstream issue #156](https://github.com/dalek-cryptography/subtle/issues/156)
  describes possible compiler optimization of the comparison's accumulated
  data dependency. Default features are disabled, so the library's
  volatile-read optimization barrier is used. The integrated release path
  was inspected as recorded below. Compiler,
  architecture and microarchitectural effects remain possible; neither
  source review nor disassembly proves general constant-time behavior.
- The crate is BSD-3-Clause licensed. Source redistributions must retain
  the copyright, conditions and disclaimer. Binary redistributions
  must reproduce them in accompanying materials. The endorsement condition
  also applies. See [THIRD-PARTY-NOTICES](../THIRD-PARTY-NOTICES.md) for
  the full required notice. Include that notice with binary distributions.

### M5B local verification evidence

Local locked checks passed on the GNU/Linux x86-64 host using real ext4
fixtures under `/tmp`. The complete suite retains 291 baseline tests and
adds 30 regressions (255 library, 7 executable-unit, 32 server-runtime and
27 TCP tests, 321 total). Child-process fixtures use two Tokio runtime
workers to bound concurrent test resource use. The initial full run
encountered four process-test readiness/shutdown failures under concurrent
startup load; the full suite passed after bounding workers and avoiding
blocking loader scheduling in disabled mode. The sandbox's UID mapping
also required host execution for real ownership checks. The CI ext4
fixture and M4 watchdog, corruption, repair and cancellation tests are
retained.

| Matrix | M5B test evidence |
| --- | --- |
| S1–S3 | Descriptor-walk and bounded-read tests, injected ownership mismatch and distinct opened inode, file modes/links/overlap, startup rejection with empty and populated AOF directories, fixed diagnostics, redacted formatting and trace-log sentinels |
| S4–S5 | Fixed-width comparison counter, binary candidates and precedence on memory/always/everysec/never; test-only executor and queue counters show zero entry on denials and connection commands |
| S6–S8 | TCP split and coalesced pipelines, isolated sockets, repeat AUTH revocation and QUIT closure, rotation and two reopens, exact attempt/denial and framing thresholds across all four backends |
| S9 | Controlled monotonic tests at deadline equality, before deadline, trickle, blocked success write, earlier idle/assembly/write limits, stop/watch closure and permit reuse |
| S10–S11 | Held shared shard/accounting guards, full 16-slot FIFO with authenticated backpressure and cancellation, isolated owner clock and bytes before one canonical SET under each persistence policy, equality expiration and repeated recovery |
| S13 | Requested/actual endpoint tables and mismatched prebound loopback listener, reserved-switch rejection and authenticated recovery/bind failure fixtures |
| S14 | Pinned Redis and redis-cli AUTH/QUIT correctness fixtures below |

The optimized executable built with rustc
`1.100.1 (20ddd0171 2026-11-25)`, LLVM 23.1.5,
`x86_64-unknown-linux-gnu`, SHA-256
`b25a1202ffcdf124f6f4e144bde493c8b3aeabbdb3c91d33b5dca788e84c2698`.
Inspection of the integrated executable with `nm`, `objdump` and
`readelf` identified `Session::classify` calling `Credential::matches`.
The comparator at virtual offset `0x1672b0` tests the public length against
64. Its loop loads both bytes at each index, uses `sete`, calls the
subtle optimization barrier, ANDs the result into the accumulator and
branches only on the index reaching 64. Relocation inspection resolves
the indirect call to `subtle::black_box` at `0x1709a0`, which stores and
loads one byte. The accumulator passes through that barrier and the final
boolean controls the caller's branch. No mismatch-dependent early exit
appeared in this specific release path. Address and hash evidence applies
to this local release only. Issue #156 remains a compiler and timing
limitation.

The following local commands completed successfully on the implementation
under review.

- `cargo fmt --all`
- `cargo fmt --all --check`
- `cargo check --locked --all-targets`
- `cargo test --locked` (321 passed)
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo build --locked --release`
- `git diff --check`

The unsupported-platform rejection test is conditional and has not been
executed on another OS. Unprivileged ownership tests inject the wrong UID
in entry metadata; they do not change a live file to another UID. A
device node rejection is exercised through the private-path boundary.
Bind-mount aliases and concurrent changes remain excluded deployment
conditions. This evidence records the M5B implementation before its independent acceptance
and green CI #53.

## Redis 6.0.16 compatibility evidence

M5A inspected the tagged upstream sources and checked the
[M4 reference](milestones/M4-ACCEPTANCE.md#redis-6016-correctness)
(build `d6ed09173b889769`, matching executable SHA-256). The reference
probes used private Unix sockets, TCP off, empty save rules and AOF off,
with and without a temporary password. RESP2 pipelines and fresh
`redis-cli` 6.0.16 PING invocations checked reference behavior. This
isolates command semantics. The first probe misread a null bulk in
COMMAND INFO. A corrected rerun verified that response and checked QUIT
on fresh sockets too. No M5 implementation or benchmark was run.

| Reference behavior | FerriteKV v1 decision |
| --- | --- |
| [Redis AUTH](https://github.com/redis/redis/blob/6.0.16/src/acl.c#L2003-L2044) accepts password alone or user and password. The probe returned ERR for password-only AUTH in disabled mode, WRONGPASS for a bad password and OK for a valid password. After OK, a failed repeat still permitted PING. | Match success, NOAUTH and WRONGPASS lines. Use shorter disabled text and FerriteKV arity wording. Exclude usernames, restrict configured format and close after failed reauthentication to prevent reuse of prior authority. |
| [Dispatch](https://github.com/redis/redis/blob/6.0.16/src/server.c#L3559-L3600) handles QUIT before lookup, then unknown and arity errors before NOAUTH. Probes confirmed an unknown command and bare GET returned ERR while pending. Even QUIT with an extra argument returned OK then EOF. | Keep valid QUIT before login, require exact arity. Mask general parser errors while pending. Never reflect unknown input. Omit HELLO. Apply smaller pending limits, deadlines and attempt caps. |
| [COMMAND](https://github.com/redis/redis/blob/6.0.16/src/server.c#L3992-L4056) returns seven fields per descriptor. COMMAND INFO reported null for QUIT. [INFO](https://github.com/redis/redis/blob/6.0.16/src/server.c#L4732-L4742) returns section text. [CONFIG GET](https://github.com/redis/redis/blob/6.0.16/src/config.c#L1016-L1026) can include password material. | Preserve basic RESP2 shapes, enumerate our own subset including QUIT, use our arities, minimal flags and empty categories. No subcommands of COMMAND, Redis version impersonation, credential lookup, glob expansion or runtime writes. |

### Client requirements

- [redis-cli authentication](https://github.com/redis/redis/blob/6.0.16/src/redis-cli.c#L758-L789)
  uses password-only AUTH without a username and skips SELECT for DB 0.
  The [connection sequence](https://github.com/redis/redis/blob/6.0.16/src/redis-cli.c#L919-L925)
  permits continued execution after an AUTH error. With the wrong
  disposable `REDISCLI_AUTH`, the observed CLI warned and exited zero
  with NOAUTH on the protected server and PONG on the open server.
  Verify replies and stderr independently of exit status. Ordinary
  one-shot RESP2 commands need no metadata handshake.
- [Interactive startup](https://github.com/redis/redis/blob/6.0.16/src/redis-cli.c#L1964-L1969)
  supplements built-in help with [bare COMMAND](https://github.com/redis/redis/blob/6.0.16/src/redis-cli.c#L542-L585).
  It checks the descriptor array, bulk name, integer arity and first key.
  Help is optional. Pre-login help receives NOAUTH. The
  [REPL consumes QUIT locally](https://github.com/redis/redis/blob/6.0.16/src/redis-cli.c#L2036-L2041).
  Test wire closure directly. INFO is for explicit inspection. No support
  claim for stats, replication, cluster, RESP3, nonzero DB or ACL modes.
- [redis-benchmark setup](https://github.com/redis/redis/blob/6.0.16/src/redis-benchmark.c#L262-L326)
  opens a separate context, optionally authenticates, then pipelines
  CONFIG GET save and appendonly. It expects arrays with at least two
  entries and takes the second as the value. The reference returned
  `[save, ""]` and `[appendonly, no]` as bulk pairs. A
  [setup warning](https://github.com/redis/redis/blob/6.0.16/src/redis-benchmark.c#L1617-L1622)
  can allow execution to continue. [Each new workload socket](https://github.com/redis/redis/blob/6.0.16/src/redis-benchmark.c#L659-L692)
  can prefix AUTH to its first pipeline and
  [consume the prefix reply](https://github.com/redis/redis/blob/6.0.16/src/redis-benchmark.c#L478-L527).
  Require DB 0, no tracking, no username, no cluster and only supported
  RESP2 requests. [The ping selection](https://github.com/redis/redis/blob/6.0.16/src/redis-benchmark.c#L1676-L1699)
  includes inline PING, which is terminal here. Only the multibulk form
  (`ping_mbulk`), plain SET and GET are targets among those built-ins.
  Source inspection and bounded protocol fixtures establish expectations,
  never throughput or end-to-end benchmark certification. Avoid real
  credentials in tool arguments, environment captures and shell history.

### M5B AUTH/QUIT client fixture

The bounded [client correctness fixture](../tests/differential/redis_authentication.py)
uses the pinned Redis 6.0.16 build `d6ed09173b889769` and matching
redis-cli 6.0.16. The Redis server executable SHA-256 is
`863e4221e24830415c0e1d052a254e0bdb57a61425d9dcbd5f1b71997dfecd1a`
and redis-cli SHA-256 is
`3577d41f5de7ff2dfd10431c365b920d4a445b34133cfd89f810f3387f7e9542`.
The local fixture passed on the reference in disabled and required mode,
and all eight FerriteKV backend/mode combinations. It uses fresh,
disposable generated credentials in private files and client environment,
isolated Unix sockets for the reference with TCP off and ephemeral
loopback for FerriteKV. It checks CLI stdout/stderr separately from exit
status, raw AUTH/QUIT responses, reconnect and the deliberate close on
failed repeat AUTH. Redis-cli 6.0.16 emits the generic
`Warning: AUTH failed` diagnostic and can exit zero after a rejected login.
No credential-bearing raw reports or timed workloads are produced.

Run the fixture with the paths of the pinned reference package executables
and the locked FerriteKV release. The root must be supported private ext4
storage. By default the fixture creates a private directory under /tmp.

```sh
python3 -B tests/differential/redis_authentication.py \
  --ferrite target/release/ferrite-kv \
  --redis-server /path/to/redis-server \
  --redis-cli /path/to/redis-cli
```

### M5C local verification evidence

The full locked Rust suite passed on GNU/Linux x86-64 using real loopback
sockets and supported ext4 fixtures. All 321 accepted M5B tests are retained,
with five additional tests (258 library, 7 executable-unit, 34 server-runtime
and 27 TCP tests, **326 total**). The new tests cover the independent golden
descriptor bytes and encoder budgets, ordinary parser exclusion, deterministic
TCP fragmentation, golden metadata replies and static errors across all
eight backend/mode combinations, and pending denial and framing thresholds.
Existing controlled shared-lock and persistent-FIFO regressions now also
exercise authorized metadata and denial paths. The clock, accounting,
expiration links, accepted AOF prefix and metadata bytes remain unchanged
before the next authorized turn. The subsequent canonical SET and repeated
recovery checks retain the M4 oracles.

All seven repository checks passed (format, format check, locked check of all
targets, full locked tests, Clippy with warnings denied, locked release build,
and Git whitespace check). No dependency or CI fixture changes are needed.

The same pinned [client correctness fixture](../tests/differential/redis_authentication.py)
now covers the metadata subset as well as the M5B connection commands. The
reference passed in both modes and FerriteKV passed all eight combinations.
The fixture checks typed configuration discovery on a separate setup socket,
seven-field COMMAND descriptors and GET help fields, fresh AUTH-prefixed
PING/SET/GET/QUIT pipelines, explicit redis-cli INFO/CONFIG calls and actual
redis-cli help startup with isolated history and configuration. The initial
script run had an incorrect fixture indentation that closed the server before
its metadata check. The corrected fixture passed in full. The reference Redis
and redis-cli hashes above matched; the tested M5C release SHA-256 was
`1bb7140b624954bc3c98c098ce3175e97b18471e9f4d465ab6351df5b7b7a6b9`.
These bounded correctness cases make no workload or performance claim.
M5C passed independent engineering review and CI #54 at
`30dc1522a50430e9865f87e8571fb484c92c586a`.

### M5D local verification evidence

The implementation retains the 326 accepted test oracles and adds 16 tests
(273 library, 7 executable-unit, 35 server-runtime and 27 TCP tests,
342 total passing). The previous wildcard-socket fixture now checks the
same non-loopback rejection with synthetic actual endpoints. Synthetic
interface records cover unique and ambiguous assignments, flags, invalid
masks, explicit and calculated broadcasts, /31 and /32, point-to-point
destinations, absent and unsupported families, IPv6 scope and lookup
failures. Tests exercise fresh snapshots and simulated endpoint swaps.
Real loopback fixtures check invalid exposure preflight, handler rejection,
and actual-endpoint failures after persistent recovery. Reopen checks verify
valid files and owner lock release under all three durability policies.
The existing authentication, metadata, storage and persistence tests pass.

All seven repository verification commands passed. The initial sandboxed
security test run failed because of restricted socket operations and mapped
filesystem ownership. The authorized run on the real ext4 filesystem and
loopback sockets passed. Archive and feature verification is recorded in the
[dependency decision](#m5d-dependency-decision). No external address was bound,
network settings changed or performance work performed. M5D passed independent
engineering review and CI #55 at `7bf3088380cde76dde99f31872c8a5d8f9155bf9`.

### M5E integrated verification

The [M5 acceptance record](milestones/M5-ACCEPTANCE.md) reconciles S1–S14
with the integrated suite, identifies the tested release and redacted evidence,
and records the two additional regressions and expanded startup checks.
M5E passed independent engineering review and [CI #56](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50593481906)
at `4a3c151dfcdab0a197749800f52c2138bb9acdf6`.

## Deterministic regression matrix

This matrix governs M5 acceptance. M5B implements applicable S1–S11,
loopback-only S13 and the AUTH/QUIT part of S14. M5C adds metadata coverage
for S3, S5–S8, S10–S12 and relevant S14 client fixtures. M5D implements
full S13 and retains applicable S1–S3 and S9–S11 coverage. M5E repeats
the integrated matrix and passed independent engineering acceptance.
Use fixed synthetic fixtures, controlled monotonic and storage clocks, manual polls, paused owners,
barriers and bounded waits. Use real ephemeral loopback TCP sockets
for network integration and private supported ext4 fixtures for AOF.
No sleeps to infer ordering. Exercise the applicable wire and lifecycle
cases against memory and each of `always`, `everysec` and `never`.
Separate independent background activity from request effects. Keep
test-only hooks out of production.

| ID | Controlled stimulus | Required oracle |
| --- | --- | --- |
| S1 | Missing, empty, relative, non-UTF-8 native and parent paths, symlink at each level, FIFO, device, hard link, wrong owner or mode, swapped inode, AOF overlap, short reads and I/O failure. File lengths 0, 63, 64, 65 and much larger. Include uppercase, NUL and trailing LF. | Absent setting alone permits disabled loopback. Only valid paths and exact lowercase contents load. Read at most 65 bytes. Test unsupported target, direct secret override and combined errors. Failures exit 1 without secret details. |
| S2 | For each invalid security combination request initialize on an empty directory and reopen on a populated pair with a stale temporary. Record file names, identities and bytes before startup. | No bind, owner, lock creation, cleanup, barrier or file change. Valid credentials plus failed recovery never bind. With valid startup and later bind failure, verify safe owner close and reopen of any installed pair. |
| S3 | Distinct credential, path and payload sentinels in success, rejection, wrong arity, fragmented AUTH, malformed suffix, unknown command and startup failure. Exercise Debug, alternate Debug, Display, nested errors, panic and join diagnostics, verbose tracing and client reports. | Inspect all captured outputs, metadata, formatted partial decoder and request, and persisted files for raw, escaped and encoded sentinels. Only allowlisted fields appear. Test failure output must itself be redacted. |
| S4 | Valid candidate and differences at first, middle and last byte. Include empty, 63, 65, 1024, embedded NUL, CRLF, invalid UTF-8 and valid-length non-hex. | Exact mode-specific lines and state. Instrument the comparison boundary in tests to verify one equal-width primitive call per 64-byte required attempt. Review release code path. Do not infer constant time from a stopwatch. |
| S5 | Fresh pending sockets for all nine ordinary commands, metadata forms, empty array, binary names, wrong arity, invalid seconds, SET options, unknowns, HELLO, mixed case and username AUTH. Repeat authorized and disabled. | Check exact precedence, no reflection and matching original authorized parser behavior. Confirm **zero** ordinary executor calls, queue calls, slot acquisitions, handoffs, locks or clock reads from denied and connection-only frames. |
| S6 | Split a login at every byte and coalesce denied reads, failed and successful AUTH, large SET, binary GET, successful repeat, failed repeat and a trailing mutation. Interrupt the success write. Interleave another socket and reconnect. | Exact ordered prefix only. No suffix after terminal failure or interrupted write. Other sockets stay pending. New credentials after restart reject the old password and recover old data. |
| S7 | Three wrong AUTHs including arity failures, eight non-AUTH denials, mixed counters with intervening attempts, buffered valid login just after cutoff. QUIT bare and with surplus arguments in each state. | Threshold reply once then close. Success just below both limits works. Verify repeat arity revocation, pending QUIT errors and valid QUIT with no later effects. Check permit reuse. |
| S8 | Pending frames at 4096 and 4097 bytes, bulk 1024 and 1025, 64 and 65 arguments, 32 and 33-byte headers. Oversized declarations without body, null, inline, overflow, bad terminators, partial EOF and malformed frame before valid login. | Isolate each limit. In-limit command errors continue subject to counters. Protocol failures are terminal, incomplete EOF silent. Verify ordinary limits after login and disabled, including a 1 MiB candidate and one byte over. |
| S9 | Hold all connection permits, advance to just before and exactly at login timeout during idle, trickle, buffered work and blocked write. Force earlier assembly and write deadlines, stop, watch closure and listener failure. | No reset or late authorization. Shutdown wins a ready poll. Check socket close, abort and join, release of all references and permits and admission of a new client after capacity returns. |
| S10 | Block a shared shard and separately fill all 16 persistent permits. Exercise denials and local replies on other sockets, then a valid authenticated store call. Stop before insertion, after insertion and during application or write. Inject fatal owner failure. | Local replies progress while healthy. Authorized work waits with backpressure. Dropped shared waiters leave state intact. Only inserted turns survive handler loss subject to owner failure. Verify cutoff, ordered drain, watchdog, join and absence of service after fatal stop. |
| S11 | Seed permanent and volatile keys including a deadline at equality. Freeze time and isolate maintenance and scheduled sync after a clean barrier. Mix failed logins, denied overwrites, reads, DEL, EXPIRE, QUIT and authorized metadata. Then perform one authorized SET. | Compare values, absolute deadlines, links, charges, floor, AOF and metadata bytes, end and sequence before the SET. No change. Decode exactly one next canonical effect. Reopen twice and verify the authorized state, with recovery barriers accounted separately. Retain M4 corruption, loss and repair tests. |
| S12 | Golden RESP2 fixtures for every metadata form, all descriptor fields, unsupported sections and subcommands, CONFIG GET wildcards, credential selectors and mutation attempts. Repeat across modes and AOF policies. | Compare full bytes, order, types, nesting, sizes and continuation. Only the documented backend fields vary. No storage query, configuration change or credential exposure. |
| S13 | Table-test requested and simulated actual IPv4 and IPv6 endpoints, flags, file modes, invalid encodings, mapped, wildcard, multicast, public, scoped, port zero, family and port swaps, lookup failure and legacy wrappers. Exercise real loopback and mismatched supplied listeners. | Verify the exact bind table, separate preflight and post-bind failure effects and no accept on mismatch. Only the policy-bound serving paths may accept eligible external endpoints. Use synthetic external addresses. Do not expose a host interface for a test. |
| S14 | Isolated Redis 6.0.16 and redis-cli correct, missing and wrong login, reconnect, reauthentication, help, explicit INFO and QUIT. Replay source-derived benchmark setup and AUTH-prefixed RESP2 fixtures on separate sockets. | Pin executable identities, assert typed replies, stderr, closure and intentional differences above. Bound and reap children. Sanitize inherited settings. Keep auth traffic out of the existing [raw differential reports](../tests/differential/README.md). No timed workload. |

## Open review questions and limitations

- The fixed-width generated credential, initial GNU/Linux-only loader
  and exact equality dependency have independent design/dependency approval.
  Portable credential provisioning remains outside M5B.
- Are the pending budgets and deliberate failed-repeat disconnect suitable
  for the supported clients? Verify with the matrix before acceptance.
  Network-wide rate controls and host isolation remain operator duties.
- The M5D interface-enumeration API and feature delta have independent
  approval. Each external deployment still requires review of trusted routing,
  firewall and tunnel requirements. Private address selection cannot attest
  to network isolation.
- Process memory protection and guaranteed erasure, per-user ACLs,
  distributed security, TLS, authenticated storage, complete denial-of-service
  prevention and full Redis compatibility remain outside this contract.
  The [M4 operational risks](milestones/M4-ACCEPTANCE.md#operations-and-open-risks)
  and [historical EXP-002 failure](ROADMAP.md#exp-002-research-obligation)
  remain unchanged.

## M7C deterministic transport verification

The [M7C review record](milestones/M7C-REVIEW.md) records real-loopback and
controlled-I/O evidence for malformed framing, AUTH transition, absolute
deadlines, permit reuse and absence of forbidden backend effects. The accepted
security boundary and resource limits remain authoritative. Coverage-guided
verification and integrated M7 acceptance are pending.
