"""Offline checks of the expiration comparison rule."""

from contextlib import redirect_stdout
import io
import json
import unittest
from unittest.mock import patch

import redis_compat as compat
import redis_expiration as expiration


class ExpirationHarnessTests(unittest.TestCase):
    def test_ttl_bracket_rounds_elapsed_up_and_allows_independent_ticks(self):
        start = 10_000_000_000
        # With quantization, 499 ms + 1 ms still rounds the remaining
        # time up. One additional nanosecond widens the lower bound.
        self.assertEqual(expiration.ttl_bounds(120, start, start + 499_000_000), (120, 120))
        bounds = expiration.ttl_bounds(120, start, start + 499_000_001)
        self.assertEqual(bounds, (119, 120))
        for value in (119, 120):
            expiration.compare_ttl(("integer", value), bounds)
        for reply in (("integer", 118), ("integer", 121), ("integer", -2), ("bulk", b"120")):
            with self.subTest(reply=reply), self.assertRaises(compat.Discrepancy):
                expiration.compare_ttl(reply, bounds)

    def test_inconclusive_timing_does_not_count_as_a_match(self):
        for end in (0, 1_000_000_000 + 119_999_000_000):
            with self.subTest(end=end), self.assertRaises(compat.EnvironmentFailure):
                expiration.ttl_bounds(120, 1_000_000_000, end)

    def test_reference_version_mismatch_prevents_launch(self):
        metadata = {"generator": {}, "redis_version": "Redis server v=7.0.16"}
        with patch.object(compat, "metadata", return_value=metadata), \
                patch.object(expiration, "expiration") as campaign, \
                redirect_stdout(io.StringIO()) as output:
            self.assertEqual(expiration.main(["--ferrite", "/ferrite", "--redis", "/redis"]), 1)
        campaign.assert_not_called()
        result = json.loads(output.getvalue())
        self.assertEqual(result["counts"]["E"], 1)
        self.assertEqual(result["counts"]["T"], 0)
        self.assertEqual(result["status"], "failed")
