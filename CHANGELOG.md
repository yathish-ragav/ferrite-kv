# Changelog

## [1.0.0] - Initial release

The first functional release of FerriteKV, a concurrent,
single-node key-value server written in Rust.

### Protocol and networking

- Bounded RESP2 request decoding and response encoding.
- Tokio-based asynchronous TCP networking.
- Ordered command pipelining.
- Compatibility with standard Redis CLI clients.
- Connection, request and resource limits.

### Storage

- Concurrent, fixed-shard in-memory storage.
- Binary-safe keys and values.
- Per-key expiration and background reclamation.
- Atomic resident-entry and logical-byte capacity limits;
  rejected writes preserve prior state.
- Live key and logical memory accounting.

### Persistence

- Optional append-only persistence.
- Configurable always, everysec and never synchronization policies.
- Startup replay and validated recovery.
- Exclusive persistence-directory ownership.
- Graceful shutdown and documented failure contracts.

### Security and reliability

- Loopback-only binding by default.
- Optional authentication.
- Bounded protocol parsing and connection deadlines.
- Explicit resource limits and documented security boundaries.

### Engineering evidence

- 798 distinct regression tests passed on the accepted
  engineering revision.
- 108 descriptive performance trials.
- 18 successful graceful recovery trials.
- Standalone Linux x86-64 release candidate verified using
  standard Redis CLI commands and persistent restart.

### Known limitations

- Implements a documented subset of Redis functionality.
- Single-node operation; no clustering or replication.
- No TLS or scripting support.
- Persistence is disabled by default.
- Performance results are host- and workload-specific.
- Formal performance qualification remains deferred under
  the documented release exception.
- Hardware power-loss durability and broad platform
  compatibility have not been independently qualified.

See docs/FINAL-PERFORMANCE.md and
docs/milestones/M8-ACCEPTANCE.md for performance evidence
and acceptance limitations.
