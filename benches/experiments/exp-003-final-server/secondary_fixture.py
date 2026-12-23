"""Untimed, bounded secondary correctness fixture for a fresh private server."""
import argparse
import ipaddress
import json
import socket
import time

from secondary import SecondaryClient, maintenance_delta
from smoke import key, value


def fixture(client, clock=time.monotonic, sleep=time.sleep):
    client.batch([(b'PING',), (b'DBSIZE',)], [b'PONG', 0])
    empty = client.info()
    if empty['resident_entries'] != 0:
        raise ValueError('server is not empty')
    client.batch([(b'SET', key(0), value(0)), (b'SET', key(1), value(1))],
                 [b'OK', b'OK'])
    client.batch([(b'TTL', key(0)), (b'GET', key(1)), (b'DBSIZE',)],
                 [-1, value(1), 2])
    populated = client.info()
    if populated['resident_entries'] != 2:
        raise ValueError('resident count mismatch')
    client.batch([(b'EXPIRE', key(1), b'1')], [1])
    deadline = clock() + 10
    while True:
        observed = client.info()
        delta = maintenance_delta(populated, observed)
        if observed['resident_entries'] == 1:
            if delta['maintenance_removed_total'] != 1:
                raise ValueError('removal not attributed to maintenance')
            break
        if observed['resident_entries'] != 2 or clock() >= deadline:
            raise ValueError('maintenance failed to remove isolated key')
        sleep(.05)
    client.batch([(b'GET', key(1)), (b'TTL', key(1)),
                  (b'GET', key(0)), (b'DBSIZE',)], [None, -2, value(0), 1])
    return dict(kind='secondary-correctness-only', status='pass', empty=empty,
                populated=populated, after=observed, maintenance_delta=delta)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--port', type=int, required=True)
    parser.add_argument('--host', default='127.0.0.1')
    parser.add_argument('--fresh-private-server', action='store_true', required=True)
    args = parser.parse_args()
    if not ipaddress.ip_address(args.host).is_loopback or not 1 <= args.port <= 65535:
        parser.error('numeric loopback address and valid port required')
    with socket.create_connection((args.host, args.port), timeout=5) as sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        print(json.dumps(fixture(SecondaryClient(sock, time.monotonic()+20)), sort_keys=True))


if __name__ == '__main__':
    main()
