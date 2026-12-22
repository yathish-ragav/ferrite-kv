#!/usr/bin/env python3
"""Materialize synthetic v1 target inputs in an empty private corpus directory."""
import argparse
import hashlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def decoder_seeds():
    manifest = ROOT / "tests/fixtures/resp2-corpus/manifest.tsv"
    for line in manifest.read_text().splitlines():
        if line.startswith("#"):
            continue
        name, mode, _, _, schedule, digest, hex_bytes, _ = line.split("\t")
        wire = bytes.fromhex(hex_bytes)
        if hashlib.sha256(wire).hexdigest() != digest:
            raise ValueError(f"seed digest mismatch: {name}")
        chunks = [int(size) for size in schedule.split(",")]
        if sum(chunks) != len(wire) or len(chunks) > 64 or any(not 1 <= n <= 256 for n in chunks[:-1]):
            raise ValueError(f"unrepresentable fragment schedule: {name}")
        descriptors = bytes(n - 1 for n in chunks[:-1])
        yield name, bytes([{"normal": 0, "pending": 1, "small": 2}[mode], len(descriptors)]) + descriptors + wire


def sized(tag, body):
    return bytes([tag]) + len(body).to_bytes(2, "little") + body


def encoder_seeds():
    # Mode, prefix length and prefix followed by the structured value grammar.
    for name, expression in [
        ("null", b"\0"), ("empty-bulk", sized(5, b"")),
        ("binary-bulk", sized(5, b"\0\xff\r\n")),
        ("integer-min", b"\2\0"), ("integer-max", b"\2\1"),
        ("simple", sized(3, b"OK")), ("static-error", sized(4, b"ERR synthetic")),
        ("invalid-line", sized(3, b"bad\r\n")),
        ("nested", b"\6\2\0" + b"\6\1" + sized(5, b"")),
        ("late-invalid", b"\6\2" + sized(5, b"ok") + b"\6\1" + sized(4, b"bad\n")),
        ("depth-eight", b"\6\1" * 8 + b"\0"),
        ("depth-nine", b"\6\1" * 9 + b"\0"),
    ]:
        yield name, b"\0\5prior" + expression
    yield "small-size-rejection", b"\1\5prior" + sized(5, b"x" * 96)
    yield "small-count-rejection", b"\1\0\6\5" + b"\0" * 5


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=["decoder_streaming", "structured_encoder"])
    parser.add_argument("corpus", type=Path)
    args = parser.parse_args()
    if not args.corpus.is_dir() or any(args.corpus.iterdir()) or args.corpus.resolve().is_relative_to(ROOT):
        raise SystemExit("require an empty directory outside the repository")
    seeds = decoder_seeds() if args.target == "decoder_streaming" else encoder_seeds()
    for name, data in seeds:
        with (args.corpus / name).open("xb") as output:
            output.write(data)
        print(f"{name}\t{len(data)}\t{hashlib.sha256(data).hexdigest()}")
