"""Focused synthetic capture regressions; no service or target execution."""
import hashlib
from pathlib import Path
import random
import tempfile
import unittest

from fuzz.ci.diagnostic_capture import LOG, StderrCapture, completion_counters, stderr_lines


def progress(index):
    return (f"#{index + 1}\tNEW    cov: 10 ft: 20 corp: 1/8b lim: 8 "
            "exec/s: 100 rss: 10Mb L: 8/8 MS: 1 ChangeByte-\n").encode()


DONE = b"#1000\tDONE   cov: 10 ft: 20\n"


class DiagnosticCaptureTest(unittest.TestCase):
    def capture(self, data, chunk_size):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        report = Path(directory.name)
        capture = StderrCapture()
        for offset in range(0, len(data), chunk_size):
            capture.feed(data[offset:offset + chunk_size])
        truncated, metadata = capture.finish(report)
        self.assertLessEqual(metadata["retained_bytes"], LOG)
        self.assertEqual(metadata["bytes"], len(data))
        self.assertEqual(metadata["sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual([p.name for p in report.iterdir()], [metadata["file"]])
        return capture, truncated, metadata, report

    def test_raw_boundary(self):
        data = b"x" * (LOG - len(DONE)) + DONE
        capture, truncated, metadata, report = self.capture(data, 4096)
        self.assertFalse(truncated)
        self.assertEqual(metadata["file"], "stderr.log")
        self.assertEqual(b"".join(stderr_lines(report, metadata)), data)
        self.assertIn(b"DONE", capture.markers)

    def test_progress_with_late_completion_and_error(self):
        prefix = b"".join(progress(i) for i in range(1000))
        for suffix in (DONE, DONE + b"No space left on device\n", DONE + DONE, b""):
            data = prefix + suffix
            with self.subTest(suffix=suffix):
                capture, truncated, metadata, report = self.capture(data, 13)
                self.assertFalse(truncated)
                self.assertEqual(metadata["file"], "stderr.log.gz")
                self.assertEqual(b"".join(stderr_lines(report, metadata)), data)
                self.assertEqual(b"DONE" in capture.markers, b"DONE" in suffix)
                self.assertEqual(b"No space left on device" in capture.markers,
                                 b"No space left on device" in suffix)
                if suffix == DONE:
                    self.assertEqual(completion_counters(report, metadata), (1000, 10, 20))
                else:
                    with self.assertRaises(ValueError):
                        completion_counters(report, metadata)

    def test_excess_ordinary_diagnostics_still_fail(self):
        prefix = b"".join(progress(i) for i in range(1000))
        for data in (b"x" * (LOG + 4096) + DONE, prefix + b"x\n" * (LOG // 2 + 1) + DONE):
            with self.subTest(size=len(data)):
                _, truncated, metadata, report = self.capture(data, 4096)
                self.assertTrue(truncated)
                self.assertEqual(metadata["file"], "stderr.log")
                self.assertEqual((report / "stderr.log").read_bytes(), data[:LOG])

    def test_compressed_cap_still_fails(self):
        rng = random.Random(1)
        data = b"".join(progress(i).rstrip(b"\n") + b' DE: "' + rng.randbytes(160).hex().encode() + b'"-\n'
                        for i in range(1000)) + DONE
        capture, truncated, metadata, report = self.capture(data, 4096)
        self.assertTrue(truncated)
        self.assertTrue(capture.compressed_overflow)
        self.assertEqual((report / metadata["file"]).read_bytes(), data[:LOG])

    def test_corrupted_retention_fails_validation(self):
        data = b"".join(progress(i) for i in range(1000)) + DONE
        _, truncated, metadata, report = self.capture(data, 4096)
        self.assertFalse(truncated)
        path = report / metadata["file"]
        path.write_bytes(path.read_bytes()[:-1])
        with self.assertRaises(ValueError):
            list(stderr_lines(report, metadata))


if __name__ == "__main__":
    unittest.main()
