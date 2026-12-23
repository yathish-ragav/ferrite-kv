"""Bounded Python-driven secondary workloads; invoked by a private supervisor."""
import argparse
import json
import socket
import statistics
import time
from contextlib import contextmanager
from pathlib import Path

from secondary import SecondaryClient
from smoke import key, value
from supervisor import process_sample

ROWS = ('rss', 'dbsize-persistent', 'dbsize-volatile')
KEYS = 10000


@contextmanager
def connect(port):
    with socket.create_connection(('127.0.0.1', port), timeout=5) as sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        yield SecondaryClient(sock, time.monotonic() + 60)


def preload(client, count, volatile=False):
    for start in range(0, count, 16):
        ids = range(start, min(start + 16, count))
        client.batch([(b'SET', key(i), value(i)) for i in ids], [b'OK'] * len(ids))
        if volatile:
            client.batch([(b'EXPIRE', key(i), b'600') for i in ids], [1] * len(ids))


def verify(client, count):
    for start in range(0, count, 16):
        ids = range(start, min(start + 16, count))
        client.batch([(b'GET', key(i)) for i in ids], [value(i) for i in ids])
    client.batch([(b'DBSIZE',)], [count])
    info = client.info()
    if info['resident_entries'] != count or info['resident_payload_bytes'] != count * 272:
        raise ValueError('dataset accounting mismatch')
    return info


def rss_samples(pid, identity):
    samples = []
    for _ in range(5):
        s = process_sample(pid)
        if s['start_ticks'] != identity or s['rss_bytes'] <= 0:
            raise ValueError('invalid RSS sample identity')
        samples.append(s)
        time.sleep(.2)
    return samples


def dbsize(client, count, seconds, clock=time.monotonic_ns):
    start = clock()
    deadline = start + seconds * 10**9
    latencies = []
    late = 0
    while clock() < deadline and len(latencies) < 1000000:
        before = clock()
        client.batch([(b'DBSIZE',)], [count])
        after = clock()
        if after > deadline:
            late += 1
            break
        latencies.append(after - before)
    if not latencies or len(latencies) == 1000000:
        raise ValueError('empty measurement or sample cap reached')
    ordered = sorted(latencies)
    return dict(operations=len(ordered), seconds=seconds, late=late,
                ops_per_second=len(ordered)/seconds,
                p50_ns=statistics.median(ordered),
                p95_ns=ordered[(95*len(ordered)+99)//100-1],
                p99_ns=ordered[(99*len(ordered)+99)//100-1],
                latencies_ns=latencies)


def run(row, port, pid, seconds):
    identity = process_sample(pid)['start_ticks']
    with connect(port) as client:
        empty = verify(client, 0)
        empty_rss = rss_samples(pid, identity) if row == 'rss' else None
        preload(client, KEYS, row == 'dbsize-volatile')
        populated = verify(client, KEYS)
        if row == 'rss':
            result = dict(empty_rss=empty_rss, populated_rss=rss_samples(pid, identity))
        else:
            result = dbsize(client, KEYS, seconds)
        final = verify(client, KEYS)
        if final['resident_charge_bytes'] != populated['resident_charge_bytes']:
            raise ValueError('resident charge changed')
    return dict(kind='secondary-python-descriptive', row=row, empty=empty,
                populated=populated, final=final, result=result, status='pass')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('row', choices=ROWS)
    p.add_argument('port', type=int)
    p.add_argument('pid', type=int)
    p.add_argument('--seconds', type=int, choices=(1, 5), default=5)
    p.add_argument('--fresh-private-server', action='store_true', required=True)
    a = p.parse_args()
    if not 1 <= a.port <= 65535 or a.pid <= 0:
        p.error('invalid port or PID')
    print(json.dumps(run(a.row, a.port, a.pid, a.seconds)))


if __name__ == '__main__':
    main()
