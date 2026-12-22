# Synthetic RESP2 corpus v1

`manifest.tsv` contains literal synthetic wire bytes in hexadecimal, their
SHA-256 (of decoded bytes), classification and number of complete requests
preceding an incomplete or terminal tail. Each row records its exact mixed
fragment schedule and boundary provenance. Every seed also runs as one
fragment and one byte per fragment. The default replay test is
`protocol::decoder::robustness::replay_synthetic_corpus_v1`.

Normal limits are 64 arguments, 1,048,576 bulk bytes, 2,097,152 frame bytes
and 32 header bytes. Pending limits reduce bulk and frame bytes to 1024 and
4096. Small limits are 4 arguments, 19 bulk bytes, 48 frame bytes and 8 header
bytes. The generator version is 1. The structured response generator and its
literal response fixtures live in `src/protocol/encoder/robustness.rs`.

To independently verify the hash of every input without installing a Rust
hash dependency, run from the repository root:

```sh
python3 - <<'PY'
import hashlib
from pathlib import Path
for line in Path('tests/fixtures/resp2-corpus/manifest.tsv').read_text().splitlines():
    if line.startswith('#'):
        continue
    name, limits, classification, count, schedule, digest, wire, provenance = line.split('\t')
    assert hashlib.sha256(bytes.fromhex(wire)).hexdigest() == digest, name
PY
```

All seed bytes are synthetic. Any future minimized regression needs its own
provenance and deterministic assertion. Working fuzz corpora and raw artifacts
belong in a separate bounded private directory.
