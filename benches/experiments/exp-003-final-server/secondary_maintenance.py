
"""Bounded background expiration study with isolated expiring keys."""

import threading
import time
from concurrent.futures import ThreadPoolExecutor

from secondary import maintenance_delta
from secondary_workloads import connect, preload, verify
from secondary_concurrent import (
    KEY_COUNT,
    WRITERS,
    overwrite_worker,
    validate_writers,
)
from smoke import key, value

EXPIRING_KEYS = 128
TTL_SECONDS = 2
LOAD_SECONDS = 5
QUIET_SECONDS = 10
POLL_SECONDS = 0.2


def preload_cohort(client):
    for start in range(0, EXPIRING_KEYS, 16):
        ids = range(
            KEY_COUNT + start,
            KEY_COUNT + min(start + 16, EXPIRING_KEYS),
        )

        client.batch(
            [(b'SET', key(i), value(i)) for i in ids],
            [b'OK'] * len(ids),
        )


def arm_cohort(client):
    for start in range(0, EXPIRING_KEYS, 16):
        ids = range(
            KEY_COUNT + start,
            KEY_COUNT + min(start + 16, EXPIRING_KEYS),
        )

        client.batch(
            [
                (b'EXPIRE', key(i), str(TTL_SECONDS).encode())
                for i in ids
            ],
            [1] * len(ids),
        )


def validate_progress(before, after):
    delta = maintenance_delta(before, after)

    removed = delta['maintenance_removed_total']
    expired = delta['expired_removed_total']

    if not 0 <= removed <= EXPIRING_KEYS:
        raise ValueError('invalid maintenance removal count')

    if expired != removed:
        raise ValueError('unattributed expiration removal')

    expected = KEY_COUNT + EXPIRING_KEYS - removed

    if after['resident_entries'] != expected:
        raise ValueError('resident entry accounting mismatch')

    if after['resident_payload_bytes'] != expected * 272:
        raise ValueError('resident payload accounting mismatch')

    if delta['maintenance_inspected_total'] < removed:
        raise ValueError('invalid maintenance inspection count')

    return delta


def observe(client, before, samples, phase, origin):
    info = client.info()

    delta = validate_progress(before, info)

    samples.append({
        'phase': phase,
        'elapsed_seconds': time.monotonic() - origin,
        'info': info,
        'delta': delta,
    })

    return delta['maintenance_removed_total']


def verify_expired_cohort(client):
    for start in range(0, EXPIRING_KEYS, 16):
        ids = range(
            KEY_COUNT + start,
            KEY_COUNT + min(start + 16, EXPIRING_KEYS),
        )

        client.batch(
            [(b'GET', key(i)) for i in ids],
            [None] * len(ids),
        )

        client.batch(
            [(b'TTL', key(i)) for i in ids],
            [-2] * len(ids),
        )


def run(port):
    if type(port) is not int or not 1 <= port <= 65535:
        raise ValueError('invalid port')

    stop = threading.Event()
    start = threading.Event()
    ready = [threading.Event() for _ in range(WRITERS)]
    samples = []

    with connect(port) as client:
        empty = verify(client, 0)

        preload(client, KEY_COUNT)

        persistent = verify(client, KEY_COUNT)

        preload_cohort(client)

        before = verify(client, KEY_COUNT + EXPIRING_KEYS)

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

                origin = time.monotonic()

                arm_cohort(client)

                deadline = time.monotonic() + LOAD_SECONDS

                while time.monotonic() < deadline:
                    if stop.is_set():
                        raise RuntimeError('writer failed')

                    observe(
                        client, before, samples,
                        'concurrent', origin,
                    )

                    time.sleep(POLL_SECONDS)

                removed_under_load = observe(
                    client, before, samples,
                    'concurrent-end', origin,
                )

            finally:
                stop.set()
                start.set()

            writers = [
                future.result(timeout=10)
                for future in futures
            ]

        writer_totals = validate_writers(writers, False)

        removed_after_join = observe(
            client, before, samples,
            'writers-stopped', origin,
        )

        deadline = time.monotonic() + QUIET_SECONDS
        removed = removed_after_join

        while removed < EXPIRING_KEYS:
            if time.monotonic() >= deadline:
                raise TimeoutError(
                    'maintenance cleanup deadline exceeded'
                )

            time.sleep(POLL_SECONDS)

            removed = observe(
                client, before, samples,
                'quiescent', origin,
            )

        # Only access expired keys after physical cleanup
        # has been independently established.
        verify_expired_cohort(client)

        final = verify(client, KEY_COUNT)

        delta = validate_progress(before, final)

        if delta['maintenance_removed_total'] != EXPIRING_KEYS:
            raise ValueError('incomplete physical cleanup')

        if (
            final['resident_charge_bytes']
            != persistent['resident_charge_bytes']
        ):
            raise ValueError('resident charge not restored')

    return {
        'kind': 'secondary-python-descriptive',
        'row': 'maintenance-concurrent',
        'persistent_keys': KEY_COUNT,
        'expiring_keys': EXPIRING_KEYS,
        'ttl_seconds': TTL_SECONDS,
        'writer_count': WRITERS,
        'load_seconds': LOAD_SECONDS,
        'quiet_timeout_seconds': QUIET_SECONDS,
        'empty': empty,
        'persistent': persistent,
        'before': before,
        'final': final,
        'maintenance_delta': delta,
        'removed_under_load': removed_under_load,
        'removed_during_writer_shutdown': (
            removed_after_join - removed_under_load
        ),
        'removed_during_quiescence': (
            EXPIRING_KEYS - removed_after_join
        ),
        'writers': writers,
        'writer_totals': writer_totals,
        'samples': samples,
        'status': 'pass',
    }
