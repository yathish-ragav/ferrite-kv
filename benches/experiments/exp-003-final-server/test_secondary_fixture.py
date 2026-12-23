import unittest
from unittest.mock import Mock
from secondary import COUNTERS
from secondary_fixture import fixture


def snapshot(entries, removed=0):
    return dict(dict.fromkeys(COUNTERS, 0), resident_entries=entries,
                maintenance_removed_total=removed)


class FixtureTests(unittest.TestCase):
    def test_success(self):
        client = Mock()
        client.info.side_effect = [snapshot(0), snapshot(2), snapshot(2), snapshot(1, 1)]
        result = fixture(client, clock=lambda: 0, sleep=lambda _: None)
        self.assertEqual(result['status'], 'pass')
        self.assertEqual(client.batch.call_count, 5)

    def test_unattributed_removal(self):
        client = Mock()
        client.info.side_effect = [snapshot(0), snapshot(2), snapshot(1)]
        with self.assertRaisesRegex(ValueError, 'not attributed'):
            fixture(client)

    def test_timeout(self):
        client = Mock()
        client.info.side_effect = [snapshot(0), snapshot(2), snapshot(2)]
        with self.assertRaisesRegex(ValueError, 'failed to remove'):
            fixture(client, clock=Mock(side_effect=[0, 11]))
