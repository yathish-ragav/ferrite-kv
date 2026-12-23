
"""Bounded matched TTL workload for a fresh private memory-only server."""

import statistics
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from secondary_workloads import connect, preload, verify
from smoke import key, value


KEY_COUNT = 10000
CLIENTS = 16
MAX_ACTIONS = 100000
TTL_SECONDS = 600
BATCH_SIZE = 16


def execute_action(client, index, write, expiring):
    k = key(index)
    v = value(index)

    if write:
        client.batch([(b'SET', k, v)], [b'OK'])

        if expiring:
            client.batch(
                [(b'EXPIRE', k, str(TTL_SECONDS).encode())],
                [1],
            )
            return 2

        return 1

    client.batch([(b'GET', k)], [v])
    return 1


def measure(client, expiring, seconds, clock=time.monotonic_ns):
    if type(expiring) is not bool:
        raise ValueError('invalid expiration mode')

    if seconds not in (1, 5):
        raise ValueError('unsupported measurement duration')

    start = clock()
    deadline = start + seconds * 10**9

    latencies = []
    commands = 0
    reads = 0
    writes = 0
    late_actions = 0
    late_commands = 0

    while clock() < deadline:
        action = len(latencies)

        if action >= MAX_ACTIONS:
            raise ValueError('measurement action cap reached')

        index = action % KEY_COUNT
        write = action % 20 == 0

        before = clock()

        count = execute_action(
            client, index, write, expiring
        )

        after = clock()

        if after > deadline:
            late_actions += 1
            late_commands += count
            break

        latencies.append(after - before)
        commands += count

        if write:
            writes += 1
        else:
            reads += 1

    if not latencies:
        raise ValueError('empty measurement')

    if commands != reads + writes * (2 if expiring else 1):
        raise ValueError('command accounting mismatch')

    ordered = sorted(latencies)
    n = len(ordered)

    return {
        'seconds': seconds,
        'logical_actions': n,
        'resp_commands': commands,
        'reads': reads,
        'writes': writes,
        'hits': reads,
        'misses': 0,
        'late_actions': late_actions,
        'late_commands': late_commands,
        'actions_per_second': n / seconds,
        'commands_per_second': commands / seconds,
        'p50_ns': statistics.median(ordered),
        'p95_ns': ordered[(95 * n + 99) // 100 - 1],
        'p99_ns': ordered[(99 * n + 99) // 100 - 1],
        'latencies_ns': latencies,
    }


def verify_ttl_metadata(client, expiring):
    """Verify expiration metadata outside the timed window."""

    checked = 0

    for index in range(KEY_COUNT):
        client.remaining()
        client.sock.sendall(
            encode_ttl_command(key(index))
        )

        ttl = client.reply()

        if type(ttl) is not int:
            raise ValueError('invalid TTL response')

        if expiring:
            if not 0 < ttl <= TTL_SECONDS:
                raise ValueError(
                    f'unexpected volatile TTL: '
                    f'key={index}, ttl={ttl}'
                )
        elif ttl != -1:
            raise ValueError(
                f'unexpected persistent TTL: '
                f'key={index}, ttl={ttl}'
            )

        if client.buf:
            raise ValueError('unexpected trailing TTL reply')

        checked += 1

    return checked


def encode_ttl_command(k):
    """Encode one TTL request using the existing RESP encoder."""

    from smoke import encode

    return encode(b'TTL', k)


def concurrent_worker(
    port,
    worker_id,
    expiring,
    ready,
    start,
    stop,
    window,
):
    """Execute a bounded workload over one disjoint key range."""

    latencies = []
    reads = 0
    writes = 0
    commands = 0
    late_actions = 0
    late_commands = 0

    first = worker_id * KEY_COUNT // CLIENTS
    end = (worker_id + 1) * KEY_COUNT // CLIENTS
    range_size = end - first

    if range_size <= 0:
        raise ValueError('empty TTL worker key range')

    try:
        with connect(port) as client:
            ready.set()

            if not start.wait(10):
                raise TimeoutError('TTL worker start timeout')

            if stop.is_set():
                raise RuntimeError('TTL worker startup aborted')

            deadline = window['deadline']

            while time.monotonic_ns() < deadline:
                if stop.is_set():
                    raise RuntimeError('TTL peer worker failed')

                action = len(latencies)

                if action >= MAX_ACTIONS:
                    raise ValueError(
                        'TTL worker sample cap reached'
                    )

                index = first + action % range_size
                write = action % 20 == 0

                before = time.monotonic_ns()

                if before >= deadline:
                    break

                count = execute_action(
                    client, index, write, expiring
                )

                after = time.monotonic_ns()

                if after > deadline:
                    late_actions += 1
                    late_commands += count
                    break

                latencies.append(after - before)
                commands += count

                if write:
                    writes += 1
                else:
                    reads += 1

    except BaseException:
        stop.set()
        raise

    finally:
        ready.set()

    return {
        'worker_id': worker_id,
        'reads': reads,
        'writes': writes,
        'resp_commands': commands,
        'late_actions': late_actions,
        'late_commands': late_commands,
        'latencies_ns': latencies,
    }


def aggregate_workers(workers, expiring, seconds):
    """Validate and aggregate completed worker measurements."""

    if type(expiring) is not bool:
        raise ValueError('invalid expiration mode')

    if seconds not in (1, 5):
        raise ValueError('unsupported measurement duration')

    identities = sorted(
        worker['worker_id'] for worker in workers
    )

    if identities != list(range(CLIENTS)):
        raise ValueError('TTL worker identity mismatch')

    latencies = []
    reads = 0
    writes = 0
    commands = 0
    late_actions = 0
    late_commands = 0

    for worker in workers:
        samples = worker['latencies_ns']
        r = worker['reads']
        w = worker['writes']
        c = worker['resp_commands']

        if any(
            type(number) is not int or number < 0
            for number in (r, w, c)
        ):
            raise ValueError('invalid TTL worker counters')

        if not samples or len(samples) != r + w:
            raise ValueError('TTL worker action mismatch')

        expected_commands = r + w * (2 if expiring else 1)

        if c != expected_commands:
            raise ValueError('TTL worker command mismatch')

        if len(samples) > MAX_ACTIONS:
            raise ValueError('TTL worker sample cap exceeded')

        if any(
            type(sample) is not int or sample <= 0
            for sample in samples
        ):
            raise ValueError('invalid TTL latency sample')

        late = worker['late_actions']
        late_count = worker['late_commands']

        if type(late) is not int or late not in (0, 1):
            raise ValueError('invalid late action count')

        if type(late_count) is not int:
            raise ValueError('invalid late command type')

        if late == 0 and late_count != 0:
            raise ValueError('unexpected late commands')

        if late == 1:
            allowed = (1, 2) if expiring else (1,)

            if late_count not in allowed:
                raise ValueError('invalid late command count')

        latencies.extend(samples)
        reads += r
        writes += w
        commands += c
        late_actions += late
        late_commands += late_count

    ordered = sorted(latencies)
    n = len(ordered)

    if n == 0:
        raise ValueError('empty concurrent TTL measurement')

    if n != reads + writes:
        raise ValueError('aggregate action mismatch')

    if commands != reads + writes * (2 if expiring else 1):
        raise ValueError('aggregate command mismatch')

    return {
        'seconds': seconds,
        'clients': CLIENTS,
        'logical_actions': n,
        'resp_commands': commands,
        'reads': reads,
        'writes': writes,
        'hits': reads,
        'misses': 0,
        'late_actions': late_actions,
        'late_commands': late_commands,
        'actions_per_second': n / seconds,
        'commands_per_second': commands / seconds,
        'p50_ns': statistics.median(ordered),
        'p95_ns': ordered[(95 * n + 99) // 100 - 1],
        'p99_ns': ordered[(99 * n + 99) // 100 - 1],
        'latencies_ns': latencies,
        'worker_actions': [
            len(worker['latencies_ns'])
            for worker in workers
        ],
    }


def measure_concurrent(port, expiring, seconds):
    """Coordinate 16 clients using a shared measurement window."""

    if type(port) is not int or not 1 <= port <= 65535:
        raise ValueError('invalid port')

    if type(expiring) is not bool:
        raise ValueError('invalid expiration mode')

    if seconds not in (1, 5):
        raise ValueError('unsupported measurement duration')

    start = threading.Event()
    stop = threading.Event()

    ready = [
        threading.Event()
        for _ in range(CLIENTS)
    ]

    window = {}

    with ThreadPoolExecutor(max_workers=CLIENTS) as pool:
        futures = [
            pool.submit(
                concurrent_worker,
                port,
                worker_id,
                expiring,
                ready[worker_id],
                start,
                stop,
                window,
            )
            for worker_id in range(CLIENTS)
        ]

        try:
            readiness_deadline = time.monotonic() + 10

            for event in ready:
                remaining = (
                    readiness_deadline - time.monotonic()
                )

                if remaining <= 0 or not event.wait(remaining):
                    raise TimeoutError('TTL readiness timeout')

            if stop.is_set():
                raise RuntimeError('TTL worker startup failed')

            window['deadline'] = (
                time.monotonic_ns() + seconds * 10**9
            )

            completion_deadline = (
                time.monotonic() + seconds + 10
            )

            start.set()

            workers = []

            for future in futures:
                remaining = (
                    completion_deadline - time.monotonic()
                )

                if remaining <= 0:
                    raise TimeoutError(
                        'TTL worker completion timeout'
                    )

                workers.append(
                    future.result(timeout=remaining)
                )

            if stop.is_set():
                raise RuntimeError('TTL worker failed')

        finally:
            stop.set()
            start.set()

    return aggregate_workers(
        workers,
        expiring,
        seconds,
    )


def run(port, expiring, seconds=5):
    """Prepare, measure and verify a private TTL workload."""

    if type(port) is not int or not 1 <= port <= 65535:
        raise ValueError('invalid port')

    if type(expiring) is not bool:
        raise ValueError('invalid expiration mode')

    if seconds not in (1, 5):
        raise ValueError('unsupported measurement duration')

    with connect(port) as client:
        empty = verify(client, 0)

        preload(
            client,
            KEY_COUNT,
            volatile=expiring,
        )

        populated = verify(client, KEY_COUNT)

        ttl_checked_before = verify_ttl_metadata(
            client,
            expiring,
        )

    result = measure_concurrent(
        port,
        expiring,
        seconds,
    )

    with connect(port) as client:
        final = verify(client, KEY_COUNT)

        ttl_checked_after = verify_ttl_metadata(
            client,
            expiring,
        )

        for field in (
            'resident_entries',
            'resident_payload_bytes',
            'resident_charge_bytes',
            'expired_removed_total',
        ):
            if final[field] != populated[field]:
                raise ValueError(
                    'unexpected accounting change: ' + field
                )

    return {
        'kind': 'secondary-python-descriptive',
        'row': 'ttl' if expiring else 'no-ttl',
        'key_count': KEY_COUNT,
        'client_count': CLIENTS,
        'ttl_seconds': TTL_SECONDS if expiring else None,
        'ttl_checked_before': ttl_checked_before,
        'ttl_checked_after': ttl_checked_after,
        'empty': empty,
        'populated': populated,
        'final': final,
        'result': result,
        'status': 'pass',
    }
