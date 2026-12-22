# Isolated M7C fuzz preparation

This workspace is separate from the normal FerriteKV crate. It pins
`bytes = 1.12.2` and `libfuzzer-sys = 0.4.13` and contains a resolved lockfile.
The sources include the reviewed protocol implementation and independent
request/response oracles by path. The production build has no fuzz dependency
or API. The workspace is prepared for independent CI build and supervisor review.
The isolated CLI lock is frozen at `ci/cargo-fuzz.lock` from qualification
revision `88893223a89f25cc68e39bcb33b81526ae9b5625`. No local build or campaign
is required. See the [tooling and resource-control review](../docs/milestones/m7c/FUZZ-PROPOSAL.md)
for the graph, licenses, advisory findings and execution prerequisites.

## Target input version 1

- `decoder_streaming` uses one mode byte (modulo three: normal, pending, small),
  one descriptor count clamped to 63, that many one-byte chunk lengths minus
  one, and the remaining raw request stream. The final fragment takes all
  remaining bytes. It compares complete and mixed feeds and byte-by-byte feeds
  up to 64 bytes with the same reviewed independent reference grammar. It
  checks exact requests and suffixes, non-growth polls, result ownership and
  terminal classification. Private retained state/work counters remain in
  the normal deterministic tests.
- `structured_encoder` uses one mode byte (normal/small), one prefix length
  byte (low six bits), prefix bytes and a bounded structured value. Tags modulo
  eight select null, eight-byte little-endian integer, integer extrema,
  simple string, error string, bulk, array, or empty bulk. Strings/bulk have
  a little-endian u16 length followed by available bytes. Array tag 6 has a
  one-byte child count and recursively parsed children, with at most 128 nodes
  and depth ten. Exhausted bytes are zeros; no allocation is based on an
  unbounded declaration. The oracle compares exact output, bounded independent
  response parsing and transactional failure. The deterministic suite retains
  its private capacity/work instrumentation and larger boundary fixtures.

`prepare_seeds.py` materializes 19 synthetic decoder seed inputs with their
recorded schedules and 14 structured synthetic encoder seeds. It verifies the
reviewed decoder wire hashes and prints exact target-input hashes. Use a new
private empty corpus directory outside the repository. No credentials, user
payloads, production traffic or raw campaign corpora are included.

`run_campaign.py` uses the qualified hosted systemd service boundary. A
privileged caller provisions a private quota-capped mount owned by `nobody`,
one approved executable and an empty root-owned private evidence directory.
The supervisor stages a read-only executable and entry script in the service
root, checks the actual cgroup and namespace limits before execution, and
retains the independent monotonic termination deadlines. The parent verifies
service cleanup before retaining bounded files under `evidence/retained/`.
Preserve the original mount if verification or retention fails.

The retained log ceiling remains 64 KiB per stream. For stderr with routine
libFuzzer NEW/REDUCE progress beyond the raw ceiling, the supervisor may retain
a single lossless gzip log within the same ceiling. Ordinary diagnostic bytes
remain capped at 64 KiB, and compression overflow remains a failed run. The
summary checks the complete decoded stream against its byte count and SHA-256
before accepting exactly one valid DONE record. Raw campaign logs remain in
the encrypted evidence archive. The original oversized-log failure fixture
and a synthetic progress-heavy success fixture exercise both paths.

## Hosted CI build and supervisor qualification

The [executed workflow](../docs/milestones/m7c/m7c-build-executed.yml)
is archived outside the active GitHub Actions directory. Its prior
qualification and final successful verification are recorded in
[M7 acceptance](../docs/milestones/M7-ACCEPTANCE.md). Ordinary Rust CI
remains unchanged. The review workflow is not active on the release branch.
The retained diagnostic tooling is development-only.
