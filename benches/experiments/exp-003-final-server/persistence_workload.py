"""Finite SET-only workload primitives for M8C.4; no server launch."""
from smoke import key, value, encode

KEYS = 10_000
MAX_WRITES = 1_000_000
AOF_LIMIT = 512 * 1024 * 1024
RECORD_BYTES = 36 + len(encode(b'SET', key(0), value(0)))


def budget(writes):
    if type(writes) is not int or not 0 <= writes <= MAX_WRITES:
        raise ValueError('invalid write budget')
    size = 24 + (KEYS + writes) * RECORD_BYTES
    if size > AOF_LIMIT:
        raise ValueError('AOF budget exceeded')
    return size


def cohort(clients, worker):
    if type(clients) is not int or clients not in (1, 16):
        raise ValueError('invalid client count')
    if type(worker) is not int or not 0 <= worker < clients:
        raise ValueError('invalid worker')
    return range(worker * KEYS // clients, (worker + 1) * KEYS // clients)


def write_at(clients, worker, action):
    keys = cohort(clients, worker)
    if type(action) is not int or not 0 <= action < MAX_WRITES // clients:
        raise ValueError('worker write budget exceeded')
    index = keys[action % len(keys)]
    variant = 1 + (action // len(keys)) % 255
    return index, value(index, variant)


def expected_values(clients, counts):
    if len(counts) != clients:
        raise ValueError('missing worker counts')
    result = {}
    for worker, count in enumerate(counts):
        keys = cohort(clients, worker)
        if type(count) is not int or not 0 <= count <= MAX_WRITES // clients:
            raise ValueError('invalid worker count')
        for offset, index in enumerate(keys):
            last = count - 1 - ((count - 1 - offset) % len(keys))
            result[index] = value(index) if last < 0 else write_at(clients, worker, last)[1]
    return result


def verify_values(client, clients, counts):
    expected = expected_values(clients, counts)
    for start in range(0, KEYS, 16):
        ids = range(start, min(start + 16, KEYS))
        client.batch([(b'GET', key(i)) for i in ids], [expected[i] for i in ids])
    client.batch([(b'DBSIZE',)], [KEYS])
