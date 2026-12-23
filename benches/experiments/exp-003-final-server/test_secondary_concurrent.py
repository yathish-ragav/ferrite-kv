
import unittest

from secondary_concurrent import (
    WRITERS,
    validate_writers,
    run,
)


class ConcurrentWorkloadTests(unittest.TestCase):

    def results(self, volatile=False):
        return [
            {
                'worker_id': i,
                'writes': 10,
                'resp_commands': 20 if volatile else 10,
            }
            for i in range(WRITERS)
        ]

    def test_persistent_accounting(self):
        result = validate_writers(self.results(), False)

        self.assertEqual(result['writes'], 40)
        self.assertEqual(result['resp_commands'], 40)

    def test_volatile_accounting(self):
        result = validate_writers(self.results(True), True)

        self.assertEqual(result['writes'], 40)
        self.assertEqual(result['resp_commands'], 80)

    def test_missing_writer(self):
        with self.assertRaises(ValueError):
            validate_writers(self.results()[:-1], False)

    def test_duplicate_writer(self):
        results = self.results()
        results[1]['worker_id'] = 0

        with self.assertRaises(ValueError):
            validate_writers(results, False)

    def test_invalid_command_accounting(self):
        results = self.results()
        results[0]['resp_commands'] = 9

        with self.assertRaises(ValueError):
            validate_writers(results, False)

    def test_inactive_writer(self):
        results = self.results()
        results[0]['writes'] = 0
        results[0]['resp_commands'] = 0

        with self.assertRaises(ValueError):
            validate_writers(results, False)

    def test_invalid_configuration(self):
        with self.assertRaises(ValueError):
            run(0, False)

        with self.assertRaises(ValueError):
            run(6379, None)

        with self.assertRaises(ValueError):
            run(6379, False, 0)


if __name__ == '__main__':
    unittest.main()
