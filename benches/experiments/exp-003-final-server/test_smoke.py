import socket
import time
import unittest
from smoke import Client, encode, key, value


class Tests(unittest.TestCase):
    def test_dataset(self):
        self.assertEqual(len({key(i) for i in range(10000)}), 10000)
        self.assertEqual(len(key(0)), 16)
        self.assertEqual(len(value(0)), 256)
        self.assertNotEqual(value(0), value(0, 1))

    def test_encoding(self):
        self.assertEqual(encode(b'GET', b'\x00\r\n'), b'*2\r\n$3\r\nGET\r\n$3\r\n\x00\r\n\r\n')

    def test_replies(self):
        a, b = socket.socketpair()
        with a, b:
            # Feed parser directly to test coalesced binary frames.
            c = Client(a, time.monotonic() + 1)
            c.buf.extend(b'+OK\r\n$256\r\n' + value(0) + b'\r\n:10\r\n$-1\r\n')
            self.assertEqual(c.reply(), b'OK')
            self.assertEqual(c.reply(), value(0))
            self.assertEqual(c.reply(), 10)
            self.assertIsNone(c.reply())

    def test_reject(self):
        a, b = socket.socketpair()
        with a, b:
            for data in (b'-ERR\r\n', b'$999\r\n', b'x'*32, b'$256\r\n'+value(0)+b'xx'):
                c = Client(a, time.monotonic()+1)
                c.buf.extend(data)
                with self.assertRaises(ValueError):
                    c.reply()


if __name__ == '__main__':
    unittest.main()
