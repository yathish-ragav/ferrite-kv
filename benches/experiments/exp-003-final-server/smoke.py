"""Bounded correctness fixture, not a performance measurement."""
import argparse
import ipaddress
import json
import random
import socket
import time

KEY_COUNT = 10_000
VALUE_LEN = 256


def key(i):
    return b'exp003:' + i.to_bytes(9, 'big')


def value(i, variant=0):
    return bytes((i + variant + j) % 256 for j in range(VALUE_LEN))


def encode(*args):
    return b'*%d\r\n' % len(args) + b''.join(
        b'$%d\r\n' % len(arg) + arg + b'\r\n' for arg in args)


class Client:
    def __init__(self, sock, deadline):
        self.sock = sock
        self.deadline = deadline
        self.buf = bytearray()

    def remaining(self):
        remaining = self.deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('fixture deadline exceeded')
        self.sock.settimeout(min(5, remaining))

    def take(self, n):
        while len(self.buf) < n:
            self.remaining()
            chunk = self.sock.recv(4096)
            if not chunk:
                raise EOFError('unexpected EOF')
            self.buf.extend(chunk)
        result = bytes(self.buf[:n])
        del self.buf[:n]
        return result

    def reply(self):
        header = bytearray()
        while not header.endswith(b'\r\n'):
            if len(header) >= 32:
                raise ValueError('response header limit')
            header.extend(self.take(1))
        line = bytes(header[:-2])
        if line in (b'+OK', b'+PONG'):
            return line[1:]
        if line == b'$-1':
            return None
        if line == b'$256':
            body = self.take(258)
            if body[-2:] != b'\r\n':
                raise ValueError('invalid bulk terminator')
            return body[:-2]
        if line.startswith(b':') and line[1:].isdigit():
            return int(line[1:])
        raise ValueError('unexpected RESP reply')

    def batch(self, commands, expected):
        if not 1 <= len(commands) <= 16 or len(commands) != len(expected):
            raise ValueError('invalid batch')
        self.remaining()
        self.sock.sendall(b''.join(encode(*cmd) for cmd in commands))
        for want in expected:
            got = self.reply()
            if type(got) is not type(want) or got != want:
                raise ValueError('reply mismatch')
        if self.buf:
            raise ValueError('unexpected trailing reply bytes')


def fixture(client):
    client.batch([(b'PING',), (b'DBSIZE',)], [b'PONG', 0])
    for start in range(0, KEY_COUNT, 16):
        ids = range(start, min(start + 16, KEY_COUNT))
        client.batch([(b'SET', key(i), value(i)) for i in ids], [b'OK'] * len(ids))
    rng = random.Random(3001)
    updated = set()
    for depth in (1, 16):
        for _ in range(20):
            ids = [rng.randrange(KEY_COUNT) for _ in range(depth)]
            client.batch([(b'GET', key(i)) for i in ids],
                         [value(i, int(i in updated)) for i in ids])
            client.batch([(b'SET', key(i), value(i, 1)) for i in ids], [b'OK'] * depth)
            updated.update(ids)
    for start in range(0, KEY_COUNT, 16):
        ids = range(start, min(start + 16, KEY_COUNT))
        client.batch([(b'GET', key(i)) for i in ids],
                     [value(i, int(i in updated)) for i in ids])
    client.batch([(b'DBSIZE',)], [KEY_COUNT])
    return {'kind': 'correctness-only', 'keys_verified': KEY_COUNT,
            'updated_keys': len(updated), 'pipeline_depths': [1, 16], 'status': 'pass'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host', default='127.0.0.1')
    parser.add_argument('--port', type=int, required=True)
    parser.add_argument('--fresh-private-server', action='store_true', required=True)
    args = parser.parse_args()
    if not ipaddress.ip_address(args.host).is_loopback or not 1 <= args.port <= 65535:
        parser.error('numeric loopback address and valid port required')
    deadline = time.monotonic() + 60
    with socket.create_connection((args.host, args.port), timeout=5) as sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        print(json.dumps(fixture(Client(sock, deadline)), sort_keys=True))


if __name__ == '__main__':
    main()
