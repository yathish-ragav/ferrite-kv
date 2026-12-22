# Coverage-guided tooling proposal (approval pending)

M7C deterministic verification is independent of this proposal. The initial
review inspected published metadata and archives. The targeted follow-up
resolved an isolated workspace lock, retrieved Cargo metadata and verified
registry checksums, licenses and RustSec advisory ranges. It prepared both
targets and the campaign supervisor. No nightly toolchain or cargo-fuzz was
installed, no fuzz dependency/target was compiled and no campaign ran.

## Toolchain and package review

Propose Linux x86_64 GNU with supported LLVM sanitizers and a C++17 compiler.
The published Rust [nightly manifest](https://static.rust-lang.org/dist/2026-06-10/channel-rust-nightly.toml)
confirms `nightly-2026-06-10-x86_64-unknown-linux-gnu` (rustc
`1.98.0-nightly (beae78130 2026-06-09)`, cargo `0.99.0-nightly (0b1123a48
2026-06-01)`) and available `rust-src` and `llvm-tools-preview` components.
Manifest SHA-256 `62894133face6c10c32614e86b43483e010652dcd5d543f51a5e7ec1c6a68fa8`.
The current supported test host has GCC C++ 11.4.0 and only the stable Rust
toolchain installed. The published `libfuzzer-sys` build script requests
C++17, despite the general cargo-fuzz README's older C++11 guidance. Require
verified compiler and linker versions, Rust toolchain manifest and matching
instrumentation on the approved host. AddressSanitizer and sanitizer coverage
are proposed for both targets. Check the actual nightly build against the
reviewed Ferrite source before campaign execution.

| Package | Pin and source commit | Package archive SHA-256 | Published lock SHA-256 |
| --- | --- | --- | --- |
| [cargo-fuzz](https://crates.io/crates/cargo-fuzz/0.13.2) | `=0.13.2`, `984c861c8dfea28055254c5f1d2659ab2cd63f76` | `5acfd01930e49823e58c30dd8012d3338a620377d7c7d4cc140ca4b2169400e2` | `f64e1eceaceb7be6365539911f45d73bfe7b3afc8370281cca943a8a28b395b3` |
| [libfuzzer-sys](https://crates.io/crates/libfuzzer-sys/0.4.13) | `=0.4.13`, `719e4efb9b8857ebaa782ae59376c8cbb78fed0f` | `a9fd2f41a1cba099f79a0b6b6c35656cf7c03351a7bae8ff0f25270f929d2` | `80943466924dd098d7599839ad102d779b830782ef1f309c596eb09d1e8b3fba` |

The [published dependency graph](fuzz-upstream-graph.tsv) records every package
version, dependency edge, registry checksum and manifest license from both
published locks (101 and 19 packages, including roots, upstream dev dependencies
and non-host platform edges). All 120 package manifests were inspected. All
118 registry dependency archive checksums matched their locks. The graph's
SHA-256 is `f4ddf1572c590312a13977f1306813d862241c33cb520e81fc97b07e974c200f`.

For the cargo-fuzz executable the direct locked dependencies are anyhow
1.0.102, cargo_metadata 0.23.1, clap 4.6.1, current_platform 0.2.0, num_cpus
1.17.0, rayon 1.12.0, rustc_version 0.4.1, tempfile 3.27.0 and toml
1.1.2+spec-1.1.0. Its lock also records test-only assert_cmd and predicates.
libfuzzer-sys uses arbitrary 1.0.0 and build-time cc 1.2.10 in its published
minimal-version lock; cc depends on jobserver 0.1.32, libc 0.2.94 and shlex
1.3.0. Optional derive and upstream test edges are shown in the graph. These
old minimum versions are historical upstream metadata. The follow-up isolated
lock selects the candidate versions and feature graph below.

Both Rust tool wrappers offer MIT or Apache-2.0 terms, and libfuzzer-sys also
declares NCSA for bundled LLVM code. The transitive manifest declarations are
permissive choices (MIT, Apache-2.0, LLVM exception, 0BSD, Unlicense, Zlib),
including `unicode-ident`'s additional Unicode-3.0 terms. `r-efi` offers LGPL
as an alternative to MIT/Apache-2.0. Review the resolved host graph and select
applicable license alternatives, preserve copyright/license notices including
NCSA and Unicode terms, and verify vendored C++ source attribution before
approval. These are declared licenses, not an audit of every source file.
Upstream [libFuzzer documentation](https://llvm.org/docs/LibFuzzer.html)
describes its maintained bug-fix status and coverage-guided execution.

## Resolved isolated workspace and advisories

The prepared [`fuzz/Cargo.toml`](../../../fuzz/Cargo.toml) uses a separate
workspace with `bytes =1.12.2`, `libfuzzer-sys =0.4.13`, resolver 3, Rust
version 1.98 and no link to the production crate's storage/network/persistence
graph. The root Cargo.toml, Cargo.lock and CI files retain their original
hashes. The [resolved lock](../../../fuzz/Cargo.lock) was generated with Cargo
metadata only. Its SHA-256 is
`7898392a4726de645a93a007f8c30c86e1182dbb8bd4ec08a56c45a968750a9a`.

[Resolved graph](fuzz-resolved-graph.tsv) records each exact package version,
registry checksum, manifest license, declared MSRV, all-platform features,
Linux host features and dependency kinds/target predicates. There are 11
registry dependencies, 8 reachable on Linux x86_64 GNU, plus the harness root.
All 11 cached published package archives matched the locked SHA-256 values.
The graph SHA-256 is
`cc7b1878e5aa44eeb8ac16c10299b2b67f84a5d2c49f3ac382b307cb014ef4a2`.
The Linux metadata SHA-256 is
`f6285fcb555dbbd8d246b9b372390c882a07e2c71eb2d3aaa4e4ba67557cec69`, and
all-platform metadata SHA-256 is
`239af2328df4e864e1175007ed59705b16fb52e0629268963748b3c03d2f2807`.

Linux active build graph: `libfuzzer-sys 0.4.13` (default/link_libfuzzer)
uses `arbitrary 1.5.0` without derive and `cc 1.15.0` with parallel build
support. cc selects find-msvc-tools 0.1.18, jobserver 0.1.36, libc 0.2.191
(default/std) and shlex 2.0.1 (default/std). `bytes 1.12.2` (default/std)
uses the same version as the production lock. The jobserver Windows edge
adds getrandom 0.4.4, cfg-if 1.0.5 and r-efi 7.2.0 in the all-platform lock;
these are outside the Linux target graph. cc's parallel feature is a build-time
capability. The approved build should set `CARGO_BUILD_JOBS=1`; campaign
worker scheduling remains disabled. All declared dependency MSRVs are at
most 1.85; libfuzzer-sys has no declared MSRV. The pinned nightly 1.98 and
GCC 11.4 C++17 are statically compatible with declared requirements. The
actual compiler/sanitizer build and smoke test are still prerequisites.

License choices for the resolved graph are MIT for bytes, MIT/Apache-2.0
for the Rust dependencies, plus NCSA for the bundled C++ libFuzzer runtime.
r-efi offers an LGPL alternative and is off-host. Preserve required notices
and confirm vendored LLVM attribution before installation. No code audit of
all package sources or execution has taken place.

Reviewed [RustSec advisory database](https://github.com/RustSec/advisory-db/tree/6fe4086e32f60eab01f048dee05c271c9b681994)
commit `6fe4086e32f60eab01f048dee05c271c9b681994` (2026-12-20). The
[advisory ledger](fuzz-advisories.tsv) records matches and patched ranges
from the exact locked versions and the previously reviewed cargo-fuzz
published lock. The harness graph has no matching active advisory in this
snapshot. bytes 1.12.2 is patched for RUSTSEC-2026-0007 (>=1.11.1), and
shlex 2.0.1 is patched for RUSTSEC-2024-0006 (>=1.3.0).

The published cargo-fuzz 0.13.2 CLI lock now has **six matching advisories**
across four packages. `anyhow 1.0.102` (RUSTSEC-2026-0190),
`crossbeam-epoch 0.9.18` (RUSTSEC-2026-0204), `rustix 1.1.4`
(RUSTSEC-2026-0486), and `serde_json 1.0.150` (RUSTSEC-2026-0649,
RUSTSEC-2026-0650, RUSTSEC-2026-0659). Resolve and independently review an
updated CLI lock containing patched versions before installing cargo-fuzz.
This is a separate tooling prerequisite; the project and harness locks do
not contain those four packages. Recheck advisories at the approval gate.
The advisory ledger SHA-256 is
`a6a9ad2648e70ed214350799cd1d664003f2870ab0f72d09f45af544b1844994`.

## Target preparation and isolation

Both [targets](../../../fuzz/README.md) compile the accepted protocol files by
path and reuse the reviewed reference oracles, moved verbatim into private
reference modules shared by normal tests and the isolated harness. No public
production API is added. The decoder uses at most 64 fragment descriptors
including the final remainder, and the encoder constructs at most 128 nodes
and depth ten. Both accept at most 64 KiB of synthetic input. The root
production crate never compiles the fuzz workspace. Its stable verification
remains independent.

For later activation use a private tool install root, separate target directory,
locked approved cargo-fuzz graph and the pinned nightly with matching
sanitizer components. After approval build each sanitizer target separately.
Check executable identity and the actual source/lock digests. The prepared
seed generator verifies the decoder corpus v1 wire digests and transforms
recorded fragmentation into target input; structured golden seeds cover line,
integer, binary, null/empty, depth and late failure. Materialization into
private temporary directories was checked (19 decoder files, 349 bytes; 14
encoder files, 303 bytes). Target-input hash-list SHA-256 values are
`e15874264041153c6cb27ca39aa6c9f3bb957c418c4dc46ccf3594850208f083` and
`d2a8eb090633e053bcb34b1d5d6977d5109c9169ffabbb101f6bc89674cfdd99`.
No target was run to generate these seeds.

## Proposed campaign supervisor and hard resource ceilings

[`fuzz/run_campaign.py`](../../../fuzz/run_campaign.py) prepares direct
single-process execution of one previously built target. The scope entry
checks actual kernel cgroup membership, exact `memory.max=536870912` and
`memory.swap.max=0` before `execve` of the target. It passes explicitly zero
jobs, workers and fork mode. Inspection of the pinned bundled LLVM
`FuzzerFlags.def` and `FuzzerDriver.cpp` confirms that multiple-process
scheduling requires positive workers and jobs, and fork mode requires a
positive fork value. The direct target arguments are:

```sh
"$target_binary" "$working_corpus" -seed=1 -max_len=65536 -runs=100000 \
  -max_total_time=60 -timeout=2 -rss_limit_mb=512 -fork=0 -jobs=0 \
  -workers=0 -artifact_prefix="$artifact_dir/"
```

The first 100,000-execution or 60-second bound ends a successful campaign.
AddressSanitizer shadow address space is distinct from RSS, so use cgroup
memory accounting instead of an address-space limit. The host read-only
preflight found unified cgroup v2 with memory and pids controllers, systemd
249.11, a reachable user manager with `DefaultMemoryAccounting=yes` and
`DefaultTasksAccounting=yes`, GCC C++ 11.4.0, and supported ext4. The sandbox
cgroup tree is read-only; resource-control activation needs a separate
supported-host action. No scope, mount, namespace or resource settings were
created or changed in this follow-up.

After explicit tooling approval, use a private mount and network namespace,
with a dedicated tmpfs mounted at the absolute campaign directory with
`size=64m,nr_inodes=4096,mode=0700,uid=<unprivileged-runner-uid>` and
`nodev,nosuid,noexec`. The namespace preparation may require transient
privileged setup followed by dropping privileges to the runner. No global
sysctl, systemd configuration or persistent mount change is required. The
mount must expose only the synthetic corpus and artifacts subdirectories at
start. Verify the approved namespace and read-only inputs/executable, with no
network or access to credential and database directories, before target
activation. The supervisor checks actual private tmpfs type, propagation,
owner/mode, filesystem block and inode caps using `findmnt` and `statvfs`.
The inode ceiling includes directories/control files and is therefore stricter
than 4096 corpus files. It checks logical bytes, each file size, file type,
links and hashes before/after; no nested filesystem may contribute files.
The tmpfs quota enforces allocated bytes during execution. Low remaining
quota, unexpected file size, output loss or ENOSPC is incomplete evidence.

The parent enters a unique transient user scope using
`systemd-run --user --scope`, `MemoryMax=536870912`, `MemorySwapMax=0`,
`RuntimeMaxSec=83s`, `TimeoutStopSec=4s` and `KillMode=control-group`. This
scope's kernel memory ceiling covers the fuzzer and its internal threads, and
its independent runtime/stop deadlines are within the 90-second outer cap.
A parent outside the scope simultaneously enforces absolute monotonic
84-second TERM and 88-second KILL thresholds with a 90-second reap/EOF bound.
Scope membership is checked at entry and after exit. Surviving members trigger
bounded scope termination and failure, with no retry. stdout and stderr are
drained concurrently and capped at 64 KiB each. The quota-bounded mount stays
available to the parent after child exit, so original inputs/artifacts can be
copied into an empty private evidence directory with hash verification before
the mount is disposed. The private evidence copy is also bounded by the same
file/byte cap; it is not a second working corpus. A failed preflight or cap
violation is an incomplete/failed run. Preserve the mount/first-failure
inputs if retention fails. No campaign results are currently claimed.

Before launching real targets, independently review the supervisor and prove
scope properties, namespace/resource caps, artifact retention, forced timeout,
quota failure and process cleanup with benign controlled fixtures on the host.
No such activation/smoke execution has occurred in this follow-up. Do not
proceed if the user manager cannot delegate/enforce cgroup limits or the
private filesystem and namespace cannot be established under approved host
controls. Capture exact build/tool/host identities and source lock hashes,
actual executions, elapsed time, coverage counters, seed, start/end corpus
hashes, log and artifact digests, and exit reason. Keep bounded original
artifacts privately and promote minimized findings to deterministic tests.

**Disposition:** resolved harness metadata/license/checksum/advisory review
and source/supervisor preparation complete. Patched cargo-fuzz CLI graph
review, independent tooling and resource-control approval, actual nightly
and sanitizer compatibility, controlled supervisor smoke checks and bounded
coverage-guided campaigns remain outstanding. No nightly, cargo-fuzz or fuzz
build has been activated.

## Independent GitHub-hosted tooling qualification (2026-12-22)

Accepted baseline `91e2e5739c41de89ad37eb214406232240f85d0f` on
`m7/reliability` (478 default tests, accepted M7G deterministic evidence and
CI). All accepted source, tests, root manifests, normal CI and evidence are
preserved. The harness sources, seed generator, harness lock and original
supervisor remain as prepared. The 61-character libfuzzer-sys archive digest
in the historical table above contains a transcription error. The full digest
in the resolved lock and graph is
`a9fd2f41a1cba099f79a0b6b6c35656cf7c03351a7bae8ff0f28f25270f929d2`.

### Proposed workflow and tool approval sequence

The [workflow draft](m7c-tooling-proposed.yml) is deliberately stored with
this proposal. After tooling approval it can be installed as an independent,
manual-dispatch workflow under `.github/workflows/`. GitHub requires a
workflow-dispatch definition on the default branch before it can be invoked
against a selected branch; activation must be arranged explicitly during
review. The draft restricts the selected ref to `m7/reliability`, verifies
baseline ancestry and unchanged accepted source/tests/root manifests/CI, uses
read-only contents permissions, disables persisted checkout credentials, pins
action revisions and uses an isolated per-run staging directory on the VM.
There is no cache restore, cache save, recurring trigger or campaign job.
The draft has a 20-minute job cap, with resource fixture timeouts below.

The metadata-only qualification job checks the nightly manifest digest,
installs that precise nightly and components **on the approved disposable
runner**, and verifies actual Rust/Cargo identity. It downloads the verified
cargo-fuzz release archive, checks its original lock hash and conservatively
updates its separate extracted lock to the following candidate pins.

| Package | Published CLI pin | Proposed patched pin | Previous matching advisory |
| --- | --- | --- | --- |
| anyhow | 1.0.102 | 1.0.103 | RUSTSEC-2026-0190 |
| crossbeam-epoch | 0.9.18 | 0.9.20 | RUSTSEC-2026-0204 |
| rustix | 1.1.4 | 1.1.6 | RUSTSEC-2026-0486 |
| serde_json | 1.0.150 | 1.0.157 | RUSTSEC-2026-0649, 0650, 0659 |

These are candidate versions meeting the historical patched ranges. A resolved
CLI lock and full transitive review are still required. See the [RustSec
advisory database](https://rustsec.org/advisories/) and [Cargo conservative
update semantics](https://doc.rust-lang.org/cargo/commands/cargo-update.html).
The job resolves only in the extracted CLI workspace, preserves the original
published lock in evidence, rejects absent/different patched pins, fetches both
locked graphs, collects Linux-specific and all-platform metadata, verifies
all registry archive digests, records manifest licenses and MSRVs, and copies
packaged license/copyright/notice files and every relevant advisory from a fresh
recorded RustSec database revision. The reviewer must compare the complete
candidate locks, features/edges and all matching advisory ranges (including
unsound/unmaintained notices), verify actual licenses and vendored C++ NCSA
attribution, choose applicable permissive alternatives including Unicode-3.0
and preserve notices. An incomplete graph, incompatible pin or unresolved
advisory blocks approval. Metadata collection is evidence for that review.
Neither Cargo package builds nor fuzz target execution occur in this job.

After separate review of the exact candidate lock and host qualification,
freeze the approved CLI lock and its digest in the isolated tooling area.
A subsequent separately approved CI activation must verify the same release
archive and lock digests, use the approved lock with
`cargo install --path <verified-cli-source> --locked --offline --root <private-install-root>`
using the pinned nightly, verify the resulting executable identity, and build
each existing fuzz target with cargo-fuzz 0.13.2, AddressSanitizer and sanitizer
coverage, locked/offline dependencies, one Cargo build job, the isolated
`fuzz/` manifest/target directory and the verified C++17 compiler. Review the
exact cargo-fuzz build options and actual compiler/linker command lines and
check binaries for sanitizer instrumentation and executable digests. If the
pinned nightly or build is incompatible, stop for review. The qualification
workflow deliberately stops before this approval boundary.

### Hosted-runner resource qualification

Use standard `ubuntu-24.04` x86_64, a fresh GitHub-managed VM per job with
passwordless sudo. The [runner specification](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)
lists 4 CPUs/16 GB RAM for public repositories and 2 CPUs/8 GB for private
repositories, both with 14 GB SSD. The [image inventory](https://github.com/actions/runner-images/blob/main/images/ubuntu/Ubuntu2404-Readme.md)
lists systemd 255, GCC C++ 13 and Python 3.12. These satisfy the static host
prerequisites and leave capacity for the 512 MiB campaign cgroup. The image
label is a moving image, so record its actual image/kernel/tool versions at
execution. Cgroup v2 controllers, transient service support, permissions and
namespace controls require runtime proof on the allocated VM.

The proposed CI adaptation uses a system-manager transient **service**, with
an unused unprivileged `nobody` UID verified on the VM before each service,
a restricted root and private mount/network/IPC namespaces. This provides cgroup enforcement and an allow-listed filesystem
without changing the runner's user-manager delegation or global settings.
The [systemd execution controls](https://www.freedesktop.org/software/systemd/man/255/systemd.exec.html)
and [resource controls](https://www.freedesktop.org/software/systemd/man/255/systemd.resource-control.html)
support this configuration. The benign [preflight](../../../fuzz/ci/preflight.sh)
and [fixture](../../../fuzz/ci/probe.py) specify the concrete properties:

- `MemoryMax=536870912`, `MemorySwapMax=0`, `TasksMax=16`, `OOMPolicy=kill`,
  `RuntimeMaxSec=83s`, `TimeoutStopSec=4s`, `KillMode=control-group`, and
  an independent caller cutoff of 88 seconds plus two seconds for kill.
  The fixture verifies kernel cgroup membership and exact limit files, touches
  memory to trigger cgroup OOM, and starts a TERM-resistant parent/child pair
  to verify the independent service timeout and cgroup cleanup.
- A runner-created private 64 MiB / 4096-inode tmpfs, `0700`, dedicated UID,
  `nodev,nosuid,noexec`, bound at `/campaign`. The fixture verifies mount
  flags/limits, exercises both quota failures (ENOSPC), and checks retained
  synthetic bytes after target exit. One extra task ceiling of 16 allows
  supervisor/runtime threads while bounding unexpected task creation; actual
  sanitizer compatibility must be proved before running real targets.
- A minimal root with read-only system runtime and fixture/executable,
  only the quota mount writable for campaign data, no host checkout/home,
  database/credential directories, runner sockets or external network.
  Require distinct namespace IDs, loopback-only network interfaces,
  empty inherited environment, no new privileges, no capabilities,
  inaccessible shared memory and read-only cgroup controls. Disable core dumps
  and cap individual regular file writes at 64 KiB. The preflight verifies
  isolation from inside the unprivileged service. It reports errors as failed
  qualification and does not weaken controls to accommodate a runner image.

For campaign activation, adapt only the launcher/retention interface of
`run_campaign.py` to this service boundary: maintain the existing independent
monotonic 84/88/90-second termination/reap checks and concurrent 64 KiB-per-log
capture. The service entry must verify actual kernel cgroup and namespace
properties before executing the read-only target and write scope/service
identity evidence. Use bounded privileged setup/retention outside the target,
verify service cleanup before enumerating/copying capped files, and retain
first-failure inputs even when the service or log parser detects an error.
Qualify the final supervisor with benign success, forced timeout, quota/log
failure, artifact retention and cleanup fixtures on the same runner image
before any real target executes. The current scope-based supervisor remains
pending this CI launcher adaptation and independent review; the draft checks
the proposed service isolation mechanism only.

Preserve both targets, the v1 synthetic seed sets and exact seed hashes,
seed 1, 64 KiB input, 100,000 runs/60 seconds (first reached), two seconds
per input, 512 MiB RSS and cgroup memory, single worker, 90-second outer
bound, and the working corpus/artifact and log ceilings described above.
Run targets sequentially in fresh private mounts. Record actual executions,
elapsed time, coverage counters, exact target/options, build/tool/host identity,
source and lock digests, start/end corpus inventories, original failure inputs
and exit reasons. No automatic retry or minimization. Promote separately
reviewed minimized synthetic regressions to the deterministic suite. Preserve
raw artifacts privately (a public repository's Actions artifact store cannot
serve as the private sink); agree on the private retention destination before
campaign activation. The draft uploads only graph/license/advisory metadata,
checksums and benign fixture evidence. No compiler outputs, caches, raw working
corpus or temporary staging material belongs in Git or qualification uploads.

**Review disposition:** documentation confirms host capability in principle;
actual image-specific enforcement, repaired CLI resolution and advisory and
license review remain pending this proposed hosted workflow. No workflow has
been activated, tooling installed or compiled locally, fixture or campaign
executed, system setting changed, or changes committed/pushed. Stop for
independent tooling approval.


## Final CI build and supervisor preparation (2026-12-22)

Independent standard CI #80 and tooling qualification #2 passed at qualified
revision `88893223a89f25cc68e39bcb33b81526ae9b5625`. The preserved qualification
evidence is `~/Developer/ferrite-evidence/m7c-tooling.8889322/`. The frozen
[CLI lock](../../../fuzz/ci/cargo-fuzz.lock) matches `cli-candidate.lock` from
that artifact, SHA-256
`cdb72cbd4d65c1dbca7f1e07492c62670059f92dae0072f2edea5f6073a2bbd3`.
The harness lock, targets and seed generator retain their qualified bytes.

The [build workflow](m7c-build-executed.yml) is manual,
limited to `m7/reliability`, and retains the 20-minute job ceiling. Activation
requires independent approval and an available dispatch definition on the
default branch. It fetches the two frozen graphs, verifies the archives and
all 218 packaged notice digests from qualification, then compiles offline with
one Cargo build job. The [pinned cargo-fuzz source](https://github.com/rust-fuzz/cargo-fuzz/blob/984c861c8dfea28055254c5f1d2659ab2cd63f76/src/project.rs)
delegates to `cargo build`; the private wrapper adds `--locked --offline` to
that invocation and records the arguments. The CLI and harness build directories
are separate. Verbose compiler and linker logs, executable digests, and ELF
sanitizer/coverage symbol and section checks are retained for review.

The libfuzzer-sys archive digest was verified against the frozen harness lock.
Its README and manifest declare NCSA for the bundled C++ code, and the actual
C++ source headers identify Apache-2.0 with LLVM exceptions. The build retains
the packaged MIT/Apache notices, crate README and exact source attribution
headers, together with the [LLVM central license](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.6/LICENSE.TXT)
(including the legacy University of Illinois/NCSA license). The upstream central license
reference was verified at SHA-256
`8d85c1057d742e597985c7d4e6320b015a9139385cff4cbae06ffc0ebe89afee`.
The [retained license](../../../fuzz/ci/LLVM-LICENSE.txt) removes only the extra
blank line at EOF, with SHA-256
`3340babe8ac7bc6ae294d93aa01c310a250d43d5b760e5c12954882d4e5c83c7`.
The prior package notice manifest also preserves Unicode notices.

The final supervisor uses the qualified transient system service properties
and reuses the probe's kernel checks at entry. The outer parent preserves the
84/88/90-second thresholds, confirms the service is inactive or failed and its
cgroup empty before retention, and retains bounded logs and inventory hashes.
Fresh quota mounts and a benign executable exercise success, byte and inode quota
exhaustion, both log caps, cgroup OOM and a TERM-resistant parent/child timeout.
The workflow first repeats the host boundary fixtures on its allocated VM,
including byte quota enforcement. The approved target argument values and seed
hashes are unchanged. Only build metadata, notices, and benign supervisor
reports are uploaded. The two fuzz executables are built and inspected without
execution. Private raw campaign retention and campaign activation remain
separate approval decisions.

**Disposition:** proposed integration is prepared for independent review.
Actual hosted locked builds and supervisor qualification are pending. No local
tooling installation or compilation, dependency update, campaign or workflow
activation was performed.

## Subsequent disposition

The proposal above is historical. See [M7 acceptance](../M7-ACCEPTANCE.md)
for the final hosted verification and disposition. The executed review
workflow is archived and no longer active on the release branch.
