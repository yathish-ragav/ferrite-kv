"""Regression coverage for non-pipelined persistence setup."""
import unittest
from unittest.mock import patch

from persistence_driver import preload_persistence
from smoke import key, value


class RecordingClient:
    def __init__(self):
        self.calls = []

    def batch(self, commands, expected):
        self.calls.append((commands, expected))


class PersistencePreloadTests(unittest.TestCase):
    def test_sequential_acknowledged_setup(self):
        client = RecordingClient()

        with patch("persistence_driver.KEYS", 4):
            preload_persistence(client)

        self.assertEqual(
            client.calls,
            [
                ([(b"SET", key(i), value(i))], [b"OK"])
                for i in range(4)
            ],
        )

    def test_preload_stops_on_failure(self):
        class FailingClient:
            calls = 0

            def batch(self, commands, expected):
                self.calls += 1
                raise TimeoutError("simulated timeout")

        client = FailingClient()

        with self.assertRaises(TimeoutError):
            preload_persistence(client)

        self.assertEqual(client.calls, 1)


if __name__ == "__main__":
    unittest.main()
