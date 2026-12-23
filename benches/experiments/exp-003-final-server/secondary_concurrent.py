
"""DBSIZE measurements under bounded concurrent overwrite traffic."""

import threading
import time
from concurrent.futures import ThreadPoolExecutor

from secondary_workloads import (
    connect,
    preload,
    verify,
    dbsize,
)
from smoke import key, value

KEY_COUNT = 10000
WRITERS = 4
WRITE_KEYS = 1000
MAX_WRITES = 200000


def overwrite_worker(port, worker_id, stop, ready, start, volatile):
    writes = 0
    commands = 0

    try:
        with connect(port) as client:
            ready.set()

            if not start.wait(timeout=10):
                raise TimeoutError('writer start timeout')

            while not stop.is_set():
                if writes >= MAX_WRITES:
                    raise ValueError('writer action cap reached')

                index = worker_id + WRITERS * (
                    writes % (WRITE_KEYS // WRITERS)
                )

                client.batch(
                    [(b'SET', key(index), value(index))],
                    [b'OK'],
                )

                commands += 1

                if volatile:
                    client.batch(
                        [(b'EXPIRE', key(index), b'600')],
                        [1],
                    )
                    commands += 1

                writes += 1

    except BaseException:
        stop.set()
        raise

    finally:
        ready.set()

    return {
        'worker_id': worker_id,
        'writes': writes,
        'resp_commands': commands,
    }


def validate_writers(results, volatile):
    if sorted(r['worker_id'] for r in results) != list(range(WRITERS)):
        raise ValueError('writer identity mismatch')

    for result in results:
        writes = result['writes']
        commands = result['resp_commands']

        if type(writes) is not int or not 0 < writes <= MAX_WRITES:
            raise ValueError('invalid writer action count')

        expected = writes * (2 if volatile else 1)

        if commands != expected:
            raise ValueError('writer command accounting mismatch')

    return {
        'writes': sum(r['writes'] for r in results),
        'resp_commands': sum(
            r['resp_commands'] for r in results
        ),
    }


def run(port, volatile, seconds=5):
    if type(port) is not int or not 1 <= port <= 65535:
        raise ValueError('invalid port')

    if type(volatile) is not bool:
        raise ValueError('invalid expiration mode')

    if seconds not in (1, 5):
        raise ValueError('unsupported measurement duration')

    stop = threading.Event()
    start = threading.Event()
    ready = [threading.Event() for _ in range(WRITERS)]

    with connect(port) as client:
        empty = verify(client, 0)

        preload(client, KEY_COUNT)

        if volatile:
            for offset in range(WRITE_KEYS, KEY_COUNT, 16):
                ids = range(offset, min(offset + 16, KEY_COUNT))
                client.batch(
                    [(b'EXPIRE', key(i), b'600') for i in ids],
                    [1] * len(ids),
                )

        populated = verify(client, KEY_COUNT)

        with ThreadPoolExecutor(max_workers=WRITERS) as pool:
            futures = [
                pool.submit(
                    overwrite_worker,
                    port,
                    i,
                    stop,
                    ready[i],
                    start,
                    False,
                )
                for i in range(WRITERS)
            ]

            try:
                ready_deadline = time.monotonic() + 10

                for event in ready:
                    remaining = ready_deadline - time.monotonic()

                    if remaining <= 0 or not event.wait(remaining):
                        raise TimeoutError('writer readiness timeout')

                if stop.is_set():
                    raise RuntimeError('writer startup failed')

                start.set()

                result = dbsize(client, KEY_COUNT, seconds)

                if stop.is_set():
                    raise RuntimeError('writer failed during measurement')

            finally:
                stop.set()
                start.set()

            writers = [
                future.result(timeout=10)
                for future in futures
            ]

        writer_totals = validate_writers(writers, False)

        final = verify(client, KEY_COUNT)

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
        'row': (
            'dbsize-concurrent-volatile'
            if volatile
            else 'dbsize-concurrent-persistent'
        ),
        'key_count': KEY_COUNT,
        'writer_count': WRITERS,
        'writer_keys': WRITE_KEYS,
        'volatile_keys': KEY_COUNT - WRITE_KEYS if volatile else 0,
        'empty': empty,
        'populated': populated,
        'final': final,
        'result': result,
        'writers': writers,
        'writer_totals': writer_totals,
        'status': 'pass',
    }
