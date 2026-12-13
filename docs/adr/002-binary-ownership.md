# ADR-002 — Independent binary payload ownership

**Accepted for M2.** The decoder and parser implement this handoff.
Storage retention is a future requirement.

## Decision

Use immutable `Bytes` for messages, keys and values. The trusted RESP2
decoder bounds each request and copies each payload into independent
backing storage. The parser moves these handles unchanged, preserving
empty strings, NUL, CRLF and invalid UTF-8.

`Request::new` does not enforce this contract. Future ingestion paths
must validate equivalent resource limits and establish independent payload
ownership before retention. If backing size or origin is unknown, copy
the visible bytes into a dedicated allocation at that boundary. Apply the
same rule if the decoder ever starts returning shared frame slices.

## Rationale and checks

A tiny slice can keep an entire network allocation alive. Cloning its
handle retains the same allocation. Recopying every decoder payload in
the parser would duplicate work. Test that parsed SET arguments reuse
decoded payloads and point outside the original input frame.

A future GET can clone a stored value handle under the lock and encode
after unlocking. An outstanding reply can keep an overwritten value alive
beyond its removal from [logical accounting](005-storage-admission.md).
