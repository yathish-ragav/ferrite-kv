#!/usr/bin/python3
"""Benign executable exercising the real supervisor; never runs a fuzz target."""
import errno
import os
from pathlib import Path
import signal
import sys
import time

root = Path("/campaign")
mode = (root / "corpus/mode").read_text()
assert sys.argv[1:] == ["/campaign/corpus", "-seed=1", "-max_len=65536", "-runs=100000",
                       "-max_total_time=60", "-timeout=2", "-rss_limit_mb=512", "-fork=0", "-jobs=0",
                       "-workers=0", "-artifact_prefix=/campaign/artifacts/"]
(root / "artifacts/retained").write_bytes(b"synthetic supervisor fixture\n")
if mode == "timeout":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    os.fork()
    time.sleep(100)
    raise RuntimeError("service timeout failed")
elif mode in ("byte-quota", "inode-quota"):
    # Leave quota allocations in place to exercise bounded retention.
    data = b"x" * 65536 if mode == "byte-quota" else b""
    limit = 1025 if mode == "byte-quota" else 4097
    for index in range(limit):
        try:
            with (root / "corpus" / f"quota-{index}").open("xb") as output:
                output.write(data)
        except OSError as error:
            assert error.errno == errno.ENOSPC
            print("No space left on device", file=sys.stderr, flush=True)
            break
    else:
        raise RuntimeError("quota cap failed")
elif mode == "log":
    for stream in (sys.stdout, sys.stderr):
        stream.write("x" * (65536 + 4096) + "\n")
        stream.flush()
elif mode == "progress":
    for index in range(1000):
        print(f"#{index + 1}\tNEW    cov: 10 ft: 20 corp: 1/8b lim: 8 "
              "exec/s: 100 rss: 10Mb L: 8/8 MS: 1 ChangeByte-", file=sys.stderr)
    print("#1000\tDONE   cov: 10 ft: 20", file=sys.stderr)
elif mode == "oom":
    blocks = []
    for _ in range(600):
        block = bytearray(1024 * 1024)
        block[::4096] = b"x" * 256
        blocks.append(block)
    raise RuntimeError("memory ceiling failed")
else:
    assert mode == "success"
print("BENIGN FIXTURE DONE", file=sys.stderr, flush=True)
