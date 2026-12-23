import socket
import time
import unittest
from secondary import COUNTERS, SecondaryClient, parse_info, maintenance_delta


def body():
    return b'backend:memory\r\nphase:serving\r\n' + b''.join(
        name.encode() + b':0\r\n' for name in COUNTERS)


class SecondaryTests(unittest.TestCase):
    def test_info(self):
        self.assertEqual(parse_info(body()), dict.fromkeys(COUNTERS, 0))
        for invalid in (body() + b'resident_entries:1\r\n',
                        body().replace(b'backend:memory', b'backend:aof'),
                        body().replace(b'resident_entries:0', b'resident_entries:-1'),
                        body().replace(b'resident_entries:0\r\n', b''),
                        body().replace(b'resident_payload_bytes:0', b'resident_payload_bytes:1')):
            with self.assertRaises(ValueError):
                parse_info(invalid)

    def test_resp(self):
        reader, writer = socket.socketpair()
        with reader, writer:
            client = SecondaryClient(reader, time.monotonic() + 2)
            payload = body()
            writer.sendall(b':-2\r\n$%d\r\n' % len(payload) + payload + b'\r\n$65537\r\n')
            self.assertEqual(client.reply(), -2)
            self.assertEqual(client.reply(), payload)
            with self.assertRaises(ValueError):
                client.reply()

    def test_delta(self):
        before = parse_info(body())
        after = dict(before, maintenance_removed_total=3)
        self.assertEqual(maintenance_delta(before, after)['maintenance_removed_total'], 3)
        with self.assertRaises(ValueError):
            maintenance_delta(after, before)
