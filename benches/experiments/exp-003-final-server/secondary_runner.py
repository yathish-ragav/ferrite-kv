"""Run one private secondary workload with EXP-003 resource guards."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

from campaign import admission
from supervisor import (sample, guard, qualification_guard, cooldown,
                        affinity_preflight, launch_args, verify_affinity,
                        process_sample, SERVER_CPUS, DRIVER_CPUS)

ROWS = ('rss', 'dbsize-persistent', 'dbsize-volatile', 'no-ttl', 'ttl',
        'dbsize-concurrent-persistent', 'dbsize-concurrent-volatile',
        'maintenance-concurrent')


def worker(row, port, pid, seconds):
    if row in ROWS[:3]:
        from secondary_workloads import run
        return run(row, port, pid, seconds)
    if row in ROWS[3:5]:
        from secondary_ttl import run
        return run(port, row == 'ttl', seconds)
    if row in ROWS[5:7]:
        from secondary_concurrent import run
        return run(port, row.endswith('volatile'), seconds)
    from secondary_maintenance import run
    return run(port)


def stop(proc):
    if proc is not None and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


def run(root, out, row, seconds=1):
    if seconds not in (1, 5):
        raise ValueError('unsupported measurement duration')
    mode = 'smoke-only' if seconds == 1 else 'descriptive-final'
    affinity_preflight()
    if root.stat().st_dev != out.parent.stat().st_dev:
        raise RuntimeError('evidence must share repository filesystem')
    binary = root / 'target/release/ferrite-kv'
    if not binary.is_file():
        raise RuntimeError('release binary missing')
    out.mkdir()
    server = driver = None
    try:
        baseline = sample(root)
        guard(baseline)
        qualification_guard(baseline, baseline)
        admission(root, baseline, out/'admission.jsonl')
        previous = sample(root)
        guard(previous, baseline)
        qualification_guard(previous, previous)
        identities = {}
        with (out/'resources.jsonl').open('x') as resources, (out/'server.log').open('x') as log, (out/'driver.json').open('x') as raw, (out/'driver.stderr').open('x') as err:
            def observe():
                nonlocal previous
                current = sample(root)
                current['processes'] = {}
                for name, proc, mask in [('server', server, SERVER_CPUS), ('driver', driver, DRIVER_CPUS)]:
                    if proc is None:
                        continue
                    if proc.poll() is not None:
                        if name == 'server':
                            raise RuntimeError('server exited')
                        continue
                    p = process_sample(proc.pid)
                    if p['state'] in ('Z', 'X'):
                        if name == 'driver' and proc.poll() is not None:
                            continue
                        raise RuntimeError('unexpected process exit')
                    p['affinity'] = verify_affinity(proc.pid, mask)
                    if identities.setdefault(name, p['start_ticks']) != p['start_ticks']:
                        raise RuntimeError('process identity changed')
                    current['processes'][name] = p
                resources.write(json.dumps(current)+'\n')
                resources.flush()
                guard(current, baseline)
                qualification_guard(current, previous)
                previous = current
            env = dict(PATH=os.environ['PATH'], HOME=os.environ['HOME'], FERRITE_BIND_ADDR='127.0.0.1:0', FERRITE_SHARD_COUNT='16', TOKIO_WORKER_THREADS='4', RUST_LOG='info', NO_COLOR='1')
            server = subprocess.Popen(launch_args([binary], SERVER_CPUS), cwd=out, env=env, stdout=log, stderr=log)
            deadline = time.monotonic()+10
            while True:
                if server.poll() is not None:
                    raise RuntimeError('server startup failed')
                text = (out/'server.log').read_text()
                match = re.search(r'TCP listener bound.*address=127\.0\.0\.1:(\d+)', text)
                if match and re.search(r'\bstorage_shards=16\b', text):
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError('startup timeout')
                time.sleep(.1)
                if time.monotonic()-previous['time'] >= .5:
                    observe()
            observe()
            driver = subprocess.Popen(launch_args([sys.executable, '-B', Path(__file__).resolve(), '--worker', row, match[1], str(server.pid), str(seconds)], DRIVER_CPUS), stdout=raw, stderr=err)
            deadline = time.monotonic()+90
            time.sleep(.1)
            while True:
                observe()
                if driver.poll() is not None:
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError('driver timeout')
                time.sleep(.5)
            if driver.returncode != 0:
                raise RuntimeError('driver failed')
        result = json.loads((out/'driver.json').read_text())
        if result.get('status') != 'pass' or result.get('row') != row:
            raise RuntimeError('invalid workload result')
        stop(driver)
        stop(server)
        cooldown(root, baseline, out/'cooldown.jsonl')
        (out/'status.json').write_text(json.dumps({'status':'pass','row':row,'mode':mode,'seconds':seconds}))
    except BaseException as exc:
        (out/'status.json').write_text(json.dumps({'status':'failed','error':str(exc)}))
        raise
    finally:
        try:
            stop(driver)
        finally:
            stop(server)


def main():
    if len(sys.argv) == 6 and sys.argv[1] == '--worker':
        row, port, pid, seconds = sys.argv[2:]
        if row not in ROWS:
            raise ValueError('unknown row')
        seconds = int(seconds)
        if seconds not in (1, 5):
            raise ValueError('unsupported measurement duration')
        print(json.dumps(worker(row, int(port), int(pid), seconds)))
        return
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('row', choices=ROWS)
    p.add_argument('--out', type=Path, required=True)
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument('--smoke', action='store_true')
    mode.add_argument('--final', action='store_true')
    a = p.parse_args()
    run(
        Path(__file__).resolve().parents[3],
        a.out.resolve(),
        a.row,
        seconds=5 if a.final else 1,
    )


if __name__ == '__main__':
    main()
