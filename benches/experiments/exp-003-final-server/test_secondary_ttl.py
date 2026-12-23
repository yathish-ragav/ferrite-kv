
import unittest
from unittest.mock import Mock

from secondary_ttl import execute_action, measure
from smoke import key, value


class TtlWorkloadTests(unittest.TestCase):

    def test_persistent_write(self):
        client = Mock()

        count = execute_action(client, 0, True, False)

        self.assertEqual(count, 1)
        client.batch.assert_called_once_with(
            [(b'SET', key(0), value(0))],
            [b'OK'],
        )

    def test_expiring_write(self):
        client = Mock()

        count = execute_action(client, 0, True, True)

        self.assertEqual(count, 2)
        self.assertEqual(client.batch.call_count, 2)

        client.batch.assert_any_call(
            [(b'SET', key(0), value(0))],
            [b'OK'],
        )

        client.batch.assert_any_call(
            [(b'EXPIRE', key(0), b'600')],
            [1],
        )

    def test_read(self):
        client = Mock()

        count = execute_action(client, 0, False, True)

        self.assertEqual(count, 1)
        client.batch.assert_called_once_with(
            [(b'GET', key(0))],
            [value(0)],
        )

    def test_measurement_accounting(self):
        for expiring in (False, True):
            with self.subTest(expiring=expiring):
                client = Mock()

                clock = Mock(side_effect=[
                    0,
                    0, 0, 100,
                    100, 100, 200,
                    10**9,
                ])

                result = measure(
                    client, expiring, 1, clock=clock
                )

                self.assertEqual(
                    result['logical_actions'], 2
                )
                self.assertEqual(result['reads'], 1)
                self.assertEqual(result['writes'], 1)
                self.assertEqual(result['hits'], 1)
                self.assertEqual(result['misses'], 0)

                self.assertEqual(
                    result['resp_commands'],
                    3 if expiring else 2,
                )

    def test_late_action(self):
        client = Mock()

        clock = Mock(side_effect=[
            0,
            0, 0, 100,
            100, 100, 10**9 + 1,
        ])

        result = measure(client, True, 1, clock=clock)

        self.assertEqual(result['logical_actions'], 1)
        self.assertEqual(result['resp_commands'], 2)
        self.assertEqual(result['late_actions'], 1)
        self.assertEqual(result['late_commands'], 1)

    def test_invalid_duration(self):
        with self.assertRaises(ValueError):
            measure(Mock(), False, 0)


class ConcurrentTtlTests(unittest.TestCase):

    def workers(self, expiring=False):
        from secondary_ttl import CLIENTS

        return [
            {
                'worker_id': i,
                'reads': 19,
                'writes': 1,
                'resp_commands': 21 if expiring else 20,
                'late_actions': 0,
                'late_commands': 0,
                'latencies_ns': [100] * 20,
            }
            for i in range(CLIENTS)
        ]

    def test_concurrent_persistent(self):
        from secondary_ttl import aggregate_workers

        result = aggregate_workers(
            self.workers(), False, 1
        )

        self.assertEqual(result['clients'], 16)
        self.assertEqual(result['logical_actions'], 320)
        self.assertEqual(result['resp_commands'], 320)
        self.assertEqual(result['reads'], 304)
        self.assertEqual(result['writes'], 16)
        self.assertEqual(result['p99_ns'], 100)

    def test_concurrent_volatile(self):
        from secondary_ttl import aggregate_workers

        result = aggregate_workers(
            self.workers(True), True, 1
        )

        self.assertEqual(result['logical_actions'], 320)
        self.assertEqual(result['resp_commands'], 336)

    def test_missing_worker(self):
        from secondary_ttl import aggregate_workers

        with self.assertRaises(ValueError):
            aggregate_workers(
                self.workers()[:-1], False, 1
            )

    def test_invalid_commands(self):
        from secondary_ttl import aggregate_workers

        workers = self.workers()
        workers[0]['resp_commands'] = 19

        with self.assertRaises(ValueError):
            aggregate_workers(workers, False, 1)

    def test_invalid_samples(self):
        from secondary_ttl import aggregate_workers

        workers = self.workers()
        workers[0]['latencies_ns'] = []

        with self.assertRaises(ValueError):
            aggregate_workers(workers, False, 1)

    def test_late_command_accounting(self):
        from secondary_ttl import aggregate_workers

        workers = self.workers(True)
        workers[0]['late_actions'] = 1
        workers[0]['late_commands'] = 2

        result = aggregate_workers(workers, True, 1)

        self.assertEqual(result['late_actions'], 1)
        self.assertEqual(result['late_commands'], 2)



if __name__ == '__main__':
    unittest.main()
