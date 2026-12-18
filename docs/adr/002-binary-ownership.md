# ADR-002 — Independent binary payload ownership

**Implemented for M2.** TCP uses the same ownership boundaries as the
library. The executor moves PING and ECHO messages and GET snapshots
into responses. The handler drops the response after encoding.

## Decision

Use immutable `Bytes` for messages, keys and values. The trusted RESP2
decoder bounds each request and copies each payload into independent
backing storage. The parser moves these handles unchanged, preserving
empty strings, NUL, CRLF and invalid UTF-8.

`Request::new` does not enforce this contract. Future ingestion paths must
validate equivalent limits and establish independent ownership before
retention, including if the decoder ever returns shared frame slices.
Public SET borrows byte slices and copies the
visible bytes of each new key and value into independent storage after
admission checks. Overwrites copy only the replacement value. This costs
an additional copy even for independently decoded payloads.

## Rationale and checks

A tiny slice can keep an entire network allocation alive. Cloning its
handle retains the same allocation. Recopying every decoder payload in
the parser would duplicate work. Test that parsed SET arguments reuse
decoded payloads and point outside the original input frame.

Neither a `Bytes` handle nor its length establishes backing size. A trusted
transfer path would need to restrict construction or carry proof of origin
through the parser. A single copying boundary avoids both changes. Tests
use a weak reference to verify the original large owner can expire while
the stored data remains readable. This establishes independence from that
owner without measuring allocator capacity or RSS.

GET clones the stored value handle under the lock. Encoding can happen
after unlocking. A snapshot can keep a replaced or deleted value alive
beyond its removal from [logical accounting](005-storage-admission.md).
