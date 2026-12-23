"""Bounded acknowledged SET measurement; recovery is a separate supervisor stage."""
import argparse
import json
import statistics
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from persistence_workload import KEYS, MAX_WRITES, budget, cohort, write_at, verify_values
from secondary_workloads import connect
from secondary_workloads import SecondaryClient, contextmanager, socket, time
from contextlib import contextmanager
import socket
from smoke import key, value


def measure_worker(client, clients, worker, deadline, stop, clock=time.monotonic_ns):
    cohort(clients, worker)
    samples = []
    late = 0
    for action in range(MAX_WRITES // clients):
        if stop.is_set():
            raise RuntimeError('peer failed')
        index, payload = write_at(clients, worker, action)
        before = clock()
        if before >= deadline:
            break
        client.batch([(b'SET', key(index), payload)], [b'OK'])
        after = clock()
        if after > deadline:
            late = 1
            break
        samples.append(after - before)
    else:
        raise RuntimeError('write cap reached before window ended')
    return worker, samples, late


def aggregate(rows, clients, seconds):
    cohort(clients, 0)
    if seconds not in (1, 5) or sorted(r[0] for r in rows) != list(range(clients)):
        raise ValueError('invalid measurement rows')
    counts = []
    samples = []
    late = 0
    for _, values, tail in sorted(rows):
        if type(tail) is not int or tail not in (0, 1) or not values:
            raise ValueError('invalid worker result')
        if any(type(v) is not int or v <= 0 for v in values):
            raise ValueError('invalid latency')
        count = len(values) + tail
        if count > MAX_WRITES // clients:
            raise ValueError('worker budget exceeded')
        counts.append(count)
        samples.extend(values)
        late += tail
    ordered = sorted(samples)
    n = len(ordered)
    return dict(clients=clients, seconds=seconds, worker_counts=counts,
                measured_writes=n, late_writes=late, acknowledged_writes=sum(counts),
                writes_per_second=n / seconds, aof_bound_bytes=budget(sum(counts)),
                p50_ns=statistics.median(ordered), p95_ns=ordered[(95*n+99)//100-1],
                p99_ns=ordered[(99*n+99)//100-1], latencies_ns=samples)


def measure(port, clients, seconds):
    cohort(clients, 0)
    if seconds not in (1, 5):
        raise ValueError('invalid duration')
    start = threading.Event()
    stop = threading.Event()
    ready = [threading.Event() for _ in range(clients)]
    window = {}

    def worker(i):
        try:
            with persistence_connect(port) as client:
                ready[i].set()
                if not start.wait(10) or stop.is_set():
                    raise RuntimeError('startup aborted')
                return measure_worker(client, clients, i, window['deadline'], stop)
        except BaseException:
            stop.set()
            raise
        finally:
            ready[i].set()

    with ThreadPoolExecutor(max_workers=clients) as pool:
        futures = [pool.submit(worker, i) for i in range(clients)]
        try:
            end = time.monotonic() + 10
            for event in ready:
                if not event.wait(max(0, end-time.monotonic())):
                    raise TimeoutError('worker readiness')
            if stop.is_set():
                raise RuntimeError('worker startup failed')
            window['deadline'] = time.monotonic_ns() + seconds*10**9
            start.set()
            end = time.monotonic() + seconds + 10
            rows = [f.result(timeout=max(0, end-time.monotonic())) for f in futures]
        finally:
            stop.set()
            start.set()
    return aggregate(rows, clients, seconds)


@contextmanager
def persistence_connect(port):
    with socket.create_connection(('127.0.0.1', port), timeout=5) as sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        yield SecondaryClient(sock, time.monotonic() + 240)


def preload_persistence(client):
    """Use identical acknowledged, non-pipelined setup for every policy."""
    for index in range(KEYS):
        client.batch(
            [(b'SET', key(index), value(index))],
            [b'OK'],
        )


def run(port, clients, seconds):
    with persistence_connect(port) as client:
        client.batch([(b'DBSIZE',)], [0])
        preload_persistence(client)
        verify_values(client, clients, [0]*clients)
    result = measure(port, clients, seconds)
    with persistence_connect(port) as client:
        verify_values(client, clients, result['worker_counts'])
    return dict(status='pass', kind='persistence-python-descriptive', result=result)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--port', type=int, required=True)
    p.add_argument('--clients', type=int, choices=(1, 16), required=True)
    p.add_argument('--seconds', type=int, choices=(1, 5), required=True)
    p.add_argument('--fresh-private-server', action='store_true', required=True)
    a = p.parse_args()
    if not 1 <= a.port <= 65535:
        p.error('invalid port')
    print(json.dumps(run(a.port, a.clients, a.seconds)))


if __name__ == '__main__':
    main()
