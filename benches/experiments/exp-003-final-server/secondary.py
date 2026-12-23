"""M8C.3 correctness primitives; no server launch or timed execution."""
from smoke import Client, encode

MAX_INFO_BYTES = 65536
COUNTERS = ('resident_entries', 'resident_payload_bytes', 'resident_charge_bytes',
            'expired_removed_total', 'maintenance_cycles_total',
            'maintenance_inspected_total', 'maintenance_removed_total')


class SecondaryClient(Client):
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
        if line.startswith(b':'):
            number = line[1:]
            if number.lstrip(b'-').isdigit() and number.count(b'-') <= 1:
                return int(number)
        if line.startswith(b'$') and line[1:].isdigit():
            size = int(line[1:])
            if size > MAX_INFO_BYTES:
                raise ValueError('bulk response limit')
            body = self.take(size + 2)
            if body[-2:] == b'\r\n':
                return body[:-2]
        raise ValueError('unexpected RESP reply')

    def info(self):
        self.remaining()
        self.sock.sendall(encode(b'INFO', b'reliability'))
        body = self.reply()
        if self.buf:
            raise ValueError('unexpected trailing reply bytes')
        return parse_info(body)


def parse_info(body):
    if not isinstance(body, bytes) or len(body) > MAX_INFO_BYTES:
        raise ValueError('invalid INFO body')
    fields = {}
    for line in body.split(b'\r\n'):
        if not line or line.startswith(b'#'):
            continue
        name, sep, value = line.partition(b':')
        if not sep or not name or name in fields:
            raise ValueError('invalid or duplicate INFO field')
        fields[name] = value
    if fields.get(b'backend') != b'memory' or fields.get(b'phase') != b'serving':
        raise ValueError('unexpected server backend or phase')
    result = {}
    for name in COUNTERS:
        raw = fields.get(name.encode(), b'')
        if not raw.isdigit() or len(raw) > 20 or int(raw) > 2**64 - 1:
            raise ValueError('invalid reliability counter: ' + name)
        result[name] = int(raw)
    if result['resident_charge_bytes'] < result['resident_payload_bytes']:
        raise ValueError('charge below payload')
    return result


def maintenance_delta(before, after):
    """Counter deltas only; callers must isolate the expiring cohort."""
    result = {}
    for name in COUNTERS[3:]:
        delta = after[name] - before[name]
        if delta < 0:
            raise ValueError('counter regression: ' + name)
        result[name] = delta
    return result
