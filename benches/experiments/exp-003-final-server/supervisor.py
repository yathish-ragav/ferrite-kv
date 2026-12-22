"""Bounded, unqualified memory-only pilot; never a primary campaign."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import time


def validate(row, clients, pipeline, percent, seconds, seed):
    expected = dict(kind='unqualified-memory-only', clients=clients, pipeline=pipeline,
                    set_percent=percent, seconds=seconds, seed=seed, keys_verified=10000)
    if any(row.get(k) != v for k, v in expected.items()):
        raise ValueError('configuration mismatch')
    fields = ('gets', 'sets', 'batches', 'late_batch_operations', 'batch_p50_upper_ns',
              'batch_p95_upper_ns', 'batch_p99_upper_ns')
    if any(type(row.get(k)) is not int or row[k] < 0 for k in fields):
        raise ValueError('invalid counters')
    total = row['gets'] + row['sets']
    if not total or total != row['batches'] * pipeline:
        raise ValueError('operation accounting mismatch')
    if row['late_batch_operations'] > clients * pipeline or row['late_batch_operations'] % pipeline:
        raise ValueError('late accounting mismatch')
    if not 0 < row[fields[-3]] <= row[fields[-2]] <= row[fields[-1]]:
        raise ValueError('latency ordering mismatch')
    if (percent == 0 and row['sets']) or (percent == 100 and row['gets']):
        raise ValueError('workload mismatch')
    return total / seconds


def command(*args):
    return subprocess.check_output(args, text=True, timeout=20).strip()


def sample(root):
    mem = int(re.search(r'^MemAvailable:\s+(\d+)', Path('/proc/meminfo').read_text(), re.M)[1]) * 1024
    disk = shutil.disk_usage(root).free
    counters = {str(p): int(p.read_text()) for p in Path('/sys/devices/system/cpu').glob('cpu*/thermal_throttle/*_throttle_count')}
    temps = {str(p): int(p.read_text()) for p in Path('/sys/class/thermal').glob('thermal_zone*/temp')}
    return dict(time=time.monotonic(), memory=mem, disk=disk, throttle=counters, temperatures=temps,
                cpu=Path('/proc/stat').read_text().splitlines()[0])


def guard(s, baseline=None):
    if not s['throttle'] or not s['temperatures']:
        raise RuntimeError('required thermal sensors unavailable')
    if s['memory'] < (2 if baseline else 4)*1024**3 or s['disk'] < (8 if baseline else 10)*1024**3:
        raise RuntimeError('resource floor violated')
    if baseline and s['throttle'] != baseline['throttle']:
        raise RuntimeError('thermal throttle counters changed')


def qualification_guard(current, previous):
    if current['time'] - previous['time'] > 2.5:
        raise RuntimeError('resource sampling gap exceeds 2.5 seconds')
    if current['temperatures'].keys() != previous['temperatures'].keys():
        raise RuntimeError('thermal sensor set changed')
    if max(current['temperatures'].values()) >= 85000:
        raise RuntimeError('thermal ceiling reached')


def cooldown(root, baseline, output):
    start = time.monotonic()
    with output.open('w') as log:
        while True:
            current = sample(root)
            log.write(json.dumps(current) + '\n'); log.flush()
            guard(current, baseline)
            guard(current)
            if current['temperatures'].keys() != baseline['temperatures'].keys():
                raise RuntimeError('thermal sensor set changed')
            elapsed = time.monotonic() - start
            if elapsed >= 5 and all(v <= baseline['temperatures'][k] + 5000
                                    for k, v in current['temperatures'].items()):
                return
            if elapsed >= 120:
                raise RuntimeError('cooldown recovery timeout')
            time.sleep(1)


def trial(root, out, engine, clients, pipeline, percent, seed, seconds, image, qualification=False):
    out.mkdir()
    server = driver = None
    name = 'ferrite-exp003-' + out.parent.name + '-' + out.name
    created = False
    baseline = sample(root)
    guard(baseline)
    if qualification:
        qualification_guard(baseline, baseline)
    (out/'baseline.json').write_text(json.dumps(baseline))
    previous = None
    try:
        with (out/'server.log').open('w') as log, (out/'driver.json').open('w') as raw, (out/'driver.stderr').open('w') as err, (out/'resources.jsonl').open('w') as samples:
            if engine == 'ferrite':
                env = dict(PATH=os.environ['PATH'], HOME=os.environ['HOME'], FERRITE_BIND_ADDR='127.0.0.1:0', FERRITE_SHARD_COUNT='16', TOKIO_WORKER_THREADS='4', RUST_LOG='info', NO_COLOR='1')
                server = subprocess.Popen([root/'target/release/ferrite-kv'], cwd=out, env=env, stdout=log, stderr=log)
                for _ in range(100):
                    match = re.search(r'TCP listener bound.*address=127\.0\.0\.1:(\d+)', (out/'server.log').read_text())
                    if match:
                        port = match[1]
                        break
                    if server.poll() is not None:
                        raise RuntimeError('server exited')
                    time.sleep(.1)
                else:
                    raise RuntimeError('startup timeout')
            else:
                command('docker','run','--pull','never','-d','--name',name,'-p','127.0.0.1::6379',image,'redis-server','--save','','--appendonly','no')
                created = True
                port = re.fullmatch(r'127\.0\.0\.1:(\d+)', command('docker','port',name,'6379/tcp'))[1]
                for _ in range(100):
                    try:
                        if command('redis-cli','-h','127.0.0.1','-p',port,'PING') == 'PONG':
                            break
                    except subprocess.CalledProcessError:
                        pass
                    time.sleep(.1)
                else:
                    raise RuntimeError('Redis startup timeout')
            driver = subprocess.Popen([root/'target/release/examples/exp003', '127.0.0.1:'+port, str(clients),str(pipeline),str(percent),str(seconds),str(seed),'--fresh-private-server'], stdout=raw, stderr=err)
            deadline = time.monotonic()+90
            while True:
                s = sample(root)
                samples.write(json.dumps(s)+'\n'); samples.flush()
                guard(s, baseline)
                if qualification:
                    qualification_guard(s, previous if previous is not None else s)
                previous = s
                if driver.poll() is not None:
                    break
                if time.monotonic() > deadline:
                    raise RuntimeError('driver timeout')
                time.sleep(1)
            if driver.returncode:
                raise RuntimeError('driver failed')
        row = json.loads((out/'driver.json').read_text())
        rate = validate(row,clients,pipeline,percent,seconds,seed)
        if qualification and row['late_batch_operations'] * 1000 > row['gets'] + row['sets']:
            raise RuntimeError('late completion fraction exceeds 0.1%')
        return rate
    finally:
        for proc in (driver, server):
            if proc is not None and proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill(); proc.wait()
        if created:
            try:
                with (out/'redis.log').open('w') as log:
                    subprocess.run(['docker','logs',name], stdout=log, stderr=subprocess.STDOUT, timeout=20, check=False)
            finally:
                command('docker','rm','-f',name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pilot', action='store_true', required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[3]
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    image = command('docker','image','inspect','--format','{{.Id}}','redis:7.4.2-alpine')
    if image != 'sha256:02419de7eddf55aa5bcf49efb74e88fa8d931b4d77c07eff8a6b2144472b6952':
        raise RuntimeError('unexpected Redis image')
    metadata = dict(kind='unqualified-pilot', revision=command('git','-C',str(root),'rev-parse','HEAD'), image=image, binaries={p:hashlib.sha256((root/p).read_bytes()).hexdigest() for p in ('target/release/ferrite-kv','target/release/examples/exp003')})
    (out/'manifest.json').write_text(json.dumps(metadata,indent=2))
    results = {'ferrite':[], 'redis':[]}
    for rep, order in enumerate((('ferrite','redis'),('redis','ferrite'))):
        for engine in order:
            rate = trial(root,out/f'{rep}-{engine}',engine,16,16,5,42+rep,1,image)
            results[engine].append(rate)
            print(engine, rate, flush=True)
            time.sleep(5)
    (out/'summary.json').write_text(json.dumps({k:dict(rates=v,median=statistics.median(v)) for k,v in results.items()},indent=2))


if __name__ == '__main__':
    main()
