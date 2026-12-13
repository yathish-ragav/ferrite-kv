# FerriteKV — Engineering Agent Instructions

## 1. Project Mission

FerriteKV is a single-node, concurrent, Redis-compatible in-memory key-value server written in Rust.

The project has three objectives:

- Deliver a reliable, deployable systems-engineering project.
- Maintain a professional, maintainable open-source repository.
- Establish a reproducible experimental platform for potential academic publication.

Correctness and evidence take priority over implementation speed and unsupported performance claims.

## 2. Engineering Priorities

In order of priority:

1. Correctness.
2. Security.
3. Data integrity.
4. Concurrency safety.
5. Recoverability.
6. Bounded resource consumption.
7. Reliability.
8. Testing.
9. Maintainability.
10. Measured performance.
11. Documentation.

Do not sacrifice higher-priority guarantees for lower-priority improvements.

## 3. Architecture

FerriteKV is a single Rust crate with clearly separated subsystems:

- `src/protocol/`: RESP2 framing, decoding and encoding.
- `src/server/`: TCP networking and connection lifecycle.
- `src/command/`: Command validation, semantics and dispatch.
- `src/storage/`: Concurrent key-value state, expiration and eviction.
- `src/persistence/`: Append-only persistence and recovery.
- `src/config.rs`: Runtime configuration and validation.
- `src/error.rs`: Application-level errors.
- `src/main.rs`: Application startup and shutdown.
- `tests/`: Integration and system-level tests.
- `benches/`: Reproducible benchmarks.
- `docs/`: Architecture and subsystem documentation.

Preserve subsystem boundaries.

Read the relevant documentation before modifying architectural behavior.

## 4. Version 1 Scope

The intended v1 includes:

- Tokio asynchronous TCP networking.
- Bounded RESP2 protocol implementation.
- Binary-safe request and response handling.
- Ordered pipelining.
- Concurrent sharded in-memory storage.
- Core Redis-compatible commands.
- TTL expiration.
- Approximate memory accounting and sampled LRU eviction.
- Append-only persistence.
- Configurable durability policies.
- Crash recovery.
- Authentication and resource limits.
- Observability and reproducible benchmarks.

The following are outside v1 scope:

- Redis Cluster.
- Replication.
- Distributed consensus.
- Transactions.
- Lua scripting.
- Redis Streams.
- RESP3.
- TLS.
- AOF compaction.
- Full Redis compatibility.

Do not introduce out-of-scope functionality without explicit approval.

## 5. Implementation Rules

- Inspect relevant source files before editing.
- Preserve existing public interfaces unless a change is explicitly required.
- Prefer small, independently verifiable changes.
- Avoid unnecessary abstractions and dependencies.
- Do not rewrite working subsystems without justification.
- Do not use unsafe Rust without explicit approval.
- Do not suppress compiler or Clippy warnings merely to pass checks.
- Never silently weaken tests.
- Handle malformed input and expected runtime failures without panicking.
- Preserve binary-safe data handling.
- Do not log credentials, raw request payloads or sensitive values.
- Avoid unrelated formatting changes.
- Keep comments focused on contracts, invariants and non-obvious decisions.

## 6. Concurrency and Networking

- Use Tokio for asynchronous networking.
- Bound connections, frames, buffers and queues.
- Apply backpressure rather than accumulate unbounded work.
- Preserve request and response ordering within each connection.
- Never hold synchronous storage locks across await points.
- Keep critical sections narrow.
- Handle partial reads and writes correctly.
- Distinguish idle, frame-assembly and response-write timeouts.
- Ensure shutdown remains responsive under load.
- Ensure connection resources are released on errors and cancellation.
- Document concurrency invariants and cancellation behavior.

## 7. Security

- Bind to loopback by default.
- Reject non-loopback binding until authentication is implemented.
- Never introduce default credentials.
- Never commit secrets or private keys.
- Validate resource limits before allocating resources.
- Treat all network input as untrusted.
- Do not attempt to resynchronize malformed RESP2 streams.
- Close connections after terminal protocol errors.
- Avoid reflecting untrusted input into RESP error lines.
- Review new dependencies for necessity, maintenance and security.
- Do not claim that memory safety alone establishes application security.

## 8. Persistence and Data Integrity

Follow the documented persistence contract.

- Validate mutations before persistence.
- Preserve mutation ordering.
- Do not acknowledge stronger durability than the configured policy provides.
- Preserve absolute expiration semantics during recovery.
- Reject malformed complete records.
- Handle incomplete trailing records according to the documented recovery policy.
- Test recovery and failure behavior.
- Never silently discard corrupted data.

Changes to persistence ordering or durability semantics require architectural review.

## 9. Testing and Verification

Every implementation increment must include appropriate tests.

Run:

```sh
cargo fmt --all
cargo fmt --all --check
cargo check --locked --all-targets
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
git diff --check
```

Add regression tests for discovered defects.

Use real loopback TCP sockets for network integration tests.

Prefer deterministic synchronization over arbitrary sleeps. Bound test waits to prevent indefinite hangs.

Never claim a command passed unless it was actually executed successfully.

Report commands that could not be executed and explain why.

## 10. Git and Repository Safety

- Work on the current authorized feature branch.
- Inspect Git status before making changes.
- Preserve unrelated user changes.
- Do not reset, clean, force-push or rewrite Git history.
- Do not switch branches without approval.
- Do not commit or push unless explicitly instructed.
- Keep changes within the authorized implementation scope.
- Use meaningful conventional commit messages.
- Review staged changes before committing.
- GitHub Actions must pass before accepting an increment.

## 11. Research and Benchmark Integrity

FerriteKV may become the basis of a research publication.

- Do not fabricate benchmark results.
- Do not claim novelty without supporting literature review.
- Preserve experimental configurations and raw measurements.
- Record Git commits, hardware, software versions and workload parameters.
- Compare systems under equivalent configurations.
- Report negative results and limitations.
- Distinguish hypotheses from verified findings.
- Optimize only when supported by measurements.
- Preserve reproducibility of experimental artifacts.

Research requirements must not silently expand the v1 implementation scope.

## 12. Documentation

Maintain documentation alongside meaningful architectural changes.

Clearly distinguish implemented features from planned features.

The final README must explain architecture, installation, supported commands, configuration, concurrency, persistence, security, benchmarks, experimental methodology and known limitations.

Do not claim production readiness or full Redis compatibility without supporting evidence.

## 13. Agent Execution Workflow

For each assigned task:

1. Inspect relevant files and current Git status.
2. Identify applicable architectural constraints.
3. Implement only the authorized changes.
4. Add appropriate tests.
5. Run the required verification commands.
6. Review the resulting diff.
7. Report implementation details and unresolved risks.
8. Stop for engineering review.

The final report must include:

- Implementation summary.
- Files created or modified.
- Important design decisions.
- Tests added.
- Verification commands and actual results.
- Known limitations and remaining risks.
- Git diff summary.

Do not continue into another milestone without authorization.