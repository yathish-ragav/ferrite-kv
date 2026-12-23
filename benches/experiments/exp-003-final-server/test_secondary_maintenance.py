
import unittest

from secondary_maintenance import (
    KEY_COUNT,
    EXPIRING_KEYS,
    validate_progress,
    run,
)


class MaintenanceWorkloadTests(unittest.TestCase):

    def snapshot(self, removed=0):
        entries = KEY_COUNT + EXPIRING_KEYS - removed

        return {
            'resident_entries': entries,
            'resident_payload_bytes': entries * 272,
            'resident_charge_bytes': entries * 528,
            'expired_removed_total': removed,
            'maintenance_cycles_total': removed * 2,
            'maintenance_inspected_total': removed * 3,
            'maintenance_removed_total': removed,
        }

    def test_no_removal(self):
        result = validate_progress(
            self.snapshot(),
            self.snapshot(),
        )

        self.assertEqual(
            result['maintenance_removed_total'], 0
        )

    def test_partial_cleanup(self):
        result = validate_progress(
            self.snapshot(),
            self.snapshot(32),
        )

        self.assertEqual(
            result['maintenance_removed_total'], 32
        )

    def test_complete_cleanup(self):
        result = validate_progress(
            self.snapshot(),
            self.snapshot(EXPIRING_KEYS),
        )

        self.assertEqual(
            result['maintenance_removed_total'],
            EXPIRING_KEYS,
        )

    def test_unattributed_expiration(self):
        after = self.snapshot(32)
        after['expired_removed_total'] += 1

        with self.assertRaises(ValueError):
            validate_progress(self.snapshot(), after)

    def test_resident_count_mismatch(self):
        after = self.snapshot(32)
        after['resident_entries'] += 1

        with self.assertRaises(ValueError):
            validate_progress(self.snapshot(), after)

    def test_payload_mismatch(self):
        after = self.snapshot(32)
        after['resident_payload_bytes'] += 1

        with self.assertRaises(ValueError):
            validate_progress(self.snapshot(), after)

    def test_excessive_removal(self):
        with self.assertRaises(ValueError):
            validate_progress(
                self.snapshot(),
                self.snapshot(EXPIRING_KEYS + 1),
            )

    def test_inspection_mismatch(self):
        after = self.snapshot(32)
        after['maintenance_inspected_total'] = 31

        with self.assertRaises(ValueError):
            validate_progress(self.snapshot(), after)

    def test_counter_regression(self):
        with self.assertRaises(ValueError):
            validate_progress(
                self.snapshot(32),
                self.snapshot(16),
            )

    def test_invalid_port(self):
        with self.assertRaises(ValueError):
            run(0)


if __name__ == '__main__':
    unittest.main()
