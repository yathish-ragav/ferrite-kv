"""Lossless, bounded stderr retention for progress-heavy verification runs."""
import gzip
import hashlib
import re
import zlib

LOG = 64 * 1024
PROGRESS_LINE = 512
MAX_STREAM = LOG + 100000 * PROGRESS_LINE
# Only normal libFuzzer NEW/REDUCE records qualify for compact retention.
PROGRESS = re.compile(
    rb"#\d+\t(?:NEW|REDUCE) +cov: \d+ ft: \d+ corp: \d+/\d+(?:b|Kb|Mb)"
    rb" lim: \d+ exec/s: \d+ rss: \d+Mb L: \d+/\d+ MS: \d+ "
    rb"(?:[A-Za-z][A-Za-z0-9_]*-)+(?: DE: [ -~]+)?\n"
)
MARKERS = (b"DONE", b"No space left on device")
DONE = re.compile(rb"^#(\d+)\s+DONE\s+cov:\s*(\d+)\s+ft:\s*(\d+)")


class StderrCapture:
    def __init__(self):
        self.raw = bytearray()
        self.compressed = bytearray()
        self.compressor = zlib.compressobj(wbits=31)
        self.digest = hashlib.sha256()
        self.size = 0
        self.diagnostic_bytes = 0
        self.pending = b""
        self.long_line = False
        self.compressed_overflow = False
        self.markers = set()
        self.tail = b""

    def _append_compressed(self, data):
        remaining = LOG - len(self.compressed)
        self.compressed.extend(data[:remaining])
        if len(data) > remaining:
            self.compressed_overflow = True

    def _account_lines(self, data):
        *complete, self.pending = (self.pending + data).split(b"\n")
        for part in complete:
            line = part + b"\n"
            if self.long_line or len(line) > PROGRESS_LINE or not PROGRESS.fullmatch(line):
                self.diagnostic_bytes += len(line)
            self.long_line = False
        if len(self.pending) >= PROGRESS_LINE:
            self.diagnostic_bytes += len(self.pending)
            self.pending = b""
            self.long_line = True

    def feed(self, data):
        self.raw.extend(data[:LOG - len(self.raw)])
        self.size += len(data)
        self.digest.update(data)
        window = self.tail + data
        self.markers.update(marker for marker in MARKERS if marker in window)
        self.tail = window[-(max(map(len, MARKERS)) - 1):]
        if self.size > MAX_STREAM:
            self.compressed_overflow = True
        if not self.compressed_overflow:
            self._account_lines(data)
            self._append_compressed(self.compressor.compress(data))

    def finish(self, evidence):
        """Retain exactly one representation; failure keeps the original raw prefix."""
        self.diagnostic_bytes += len(self.pending)
        if not self.compressed_overflow:
            self._append_compressed(self.compressor.flush())
        overflow = self.size > LOG
        compact = overflow and not self.compressed_overflow and self.diagnostic_bytes <= LOG
        name = "stderr.log.gz" if compact else "stderr.log"
        data = self.compressed if compact else self.raw
        (evidence / name).write_bytes(data)
        return overflow and not compact, {
            "file": name, "bytes": self.size, "sha256": self.digest.hexdigest(),
            "retained_bytes": len(data),
        }


def stderr_lines(report, metadata):
    """Stream complete stderr and verify its identity without unbounded decompression."""
    name = metadata["file"]
    if name not in ("stderr.log", "stderr.log.gz"):
        raise ValueError("unexpected diagnostic file")
    path = report / name
    if not 0 <= path.stat().st_size == metadata["retained_bytes"] <= LOG:
        raise ValueError("diagnostic file size mismatch")
    digest = hashlib.sha256()
    size = 0
    opener = gzip.open if name.endswith(".gz") else open
    with opener(path, "rb") as stream:
        while line := stream.readline(LOG + 1):
            size += len(line)
            if len(line) > LOG or size > MAX_STREAM:
                raise ValueError("diagnostic stream exceeds bounds")
            digest.update(line)
            yield line
    if size != metadata["bytes"] or digest.hexdigest() != metadata["sha256"]:
        raise ValueError("diagnostic stream identity mismatch")


def completion_counters(report, metadata):
    """Require one completion record in the complete, verified diagnostic stream."""
    done = None
    for line in stderr_lines(report, metadata):
        if MARKERS[1] in line:
            raise ValueError("quota exhaustion in diagnostics")
        match = DONE.match(line)
        if match:
            if done is not None:
                raise ValueError("multiple completion records")
            done = match.groups()
    if done is None:
        raise ValueError("missing completion record")
    return tuple(map(int, done))
