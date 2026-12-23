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
    bins = row.get("completion_bins")
    if not isinstance(bins, list) or len(bins) != seconds or any(
            type(n) is not int or n < 0 or n % pipeline for n in bins):
        raise ValueError("invalid completion bins")
    if sum(bins) != total:
        raise ValueError("completion bin accounting mismatch")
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


def process_sample(pid, proc_root=Path('/proc')):
    """Linux process-wide CPU ticks and instantaneous resident bytes."""
    base = proc_root / str(pid)
    stat = (base / 'stat').read_text()
    end = stat.rfind(')')
    if end < 0 or int(stat.split(' ', 1)[0]) != pid:
        raise RuntimeError('invalid process stat identity')
    fields = stat[end + 2:].split()
    return dict(pid=pid, start_ticks=int(fields[19]),
                cpu_ticks=int(fields[11]) + int(fields[12]),
                rss_bytes=int(fields[21]) * os.sysconf('SC_PAGE_SIZE'),
                time=time.monotonic(), state=fields[0])


def process_delta(previous, current):
    if (previous['pid'], previous['start_ticks']) != (current['pid'], current['start_ticks']):
        raise RuntimeError('process identity changed')
    elapsed = current['time'] - previous['time']
    ticks = current['cpu_ticks'] - previous['cpu_ticks']
    if elapsed <= 0 or ticks < 0 or current['rss_bytes'] < 0:
        raise RuntimeError('invalid process counters')
    return 100 * ticks / os.sysconf('SC_CLK_TCK') / elapsed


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
    previous = None
    with output.open('w') as log:
        while True:
            current = sample(root)
            log.write(json.dumps(current) + '\n'); log.flush()
            guard(current, baseline)
            guard(current)
            qualification_guard(current, previous if previous is not None else current)
            previous = current
            if current['temperatures'].keys() != baseline['temperatures'].keys():
                raise RuntimeError('thermal sensor set changed')
            elapsed = time.monotonic() - start
            if elapsed >= 5 and all(v <= baseline['temperatures'][k] + 5000
                                    for k, v in current['temperatures'].items()):
                return
            if elapsed >= 120:
                raise RuntimeError('cooldown recovery timeout')
            time.sleep(1)


SERVER_CPUS = frozenset(range(4))
DRIVER_CPUS = frozenset(range(4, 8))


def affinity_preflight():
    if not SERVER_CPUS | DRIVER_CPUS <= os.sched_getaffinity(0):
        raise RuntimeError('required CPU masks unavailable')
    cores = []
    for cpu in range(8):
        base = Path(f'/sys/devices/system/cpu/cpu{cpu}')
        if int((base/'cpufreq/cpuinfo_max_freq').read_text()) != 4700000:
            raise RuntimeError('unexpected performance-core frequency')
        cores.append(tuple((base/'topology'/key).read_text().strip()
                           for key in ('physical_package_id', 'core_id')))
    if any(cores[i] != cores[i+1] for i in range(0, 8, 2)) or len(set(cores)) != 4:
        raise RuntimeError('unexpected physical CPU topology')
    if Path('/sys/class/power_supply/AC0/online').read_text().strip() != '1':
        raise RuntimeError('AC power required')


def launch_args(args, cpus):
    return ['taskset', '-c', ','.join(map(str, sorted(cpus))), *args] if cpus else args


def verify_affinity(pid, expected):
    actual = os.sched_getaffinity(pid)
    if actual != expected:
        raise RuntimeError(f'CPU affinity mismatch for PID {pid}: {sorted(actual)}')
    return sorted(actual)


def trial(root, out, engine, clients, pipeline, percent, seed, seconds, image, qualification=False, campaign_baseline=None, controlled=False, shards=16):
    if type(shards) is not int or shards not in (1, 4, 16, 64) or (engine != "ferrite" and shards != 16):
        raise ValueError("invalid benchmark shard configuration")
    if controlled:
        affinity_preflight()
    out.mkdir()
    server = driver = None
    name = 'ferrite-exp003-' + out.parent.name + '-' + out.name
    created = False
    baseline = sample(root)
    guard(baseline)
    if campaign_baseline is not None:
        guard(baseline, campaign_baseline)
        if baseline["temperatures"].keys() != campaign_baseline["temperatures"].keys():
            raise RuntimeError("thermal sensor set changed")
    if qualification:
        qualification_guard(baseline, baseline)
    (out/'baseline.json').write_text(json.dumps(baseline))
    previous = None
    try:
        with (out/'server.log').open('w') as log, (out/'driver.json').open('w') as raw, (out/'driver.stderr').open('w') as err, (out/'resources.jsonl').open('w') as samples:
            if engine == 'ferrite':
                env = dict(PATH=os.environ['PATH'], HOME=os.environ['HOME'], FERRITE_BIND_ADDR='127.0.0.1:0', FERRITE_SHARD_COUNT=str(shards), TOKIO_WORKER_THREADS='4', RUST_LOG='info', NO_COLOR='1')
                server = subprocess.Popen(launch_args([root/'target/release/ferrite-kv'], SERVER_CPUS if controlled else None), cwd=out, env=env, stdout=log, stderr=log)
                for _ in range(100):
                    match = re.search(r'TCP listener bound.*address=127\.0\.0\.1:(\d+)', (out/'server.log').read_text())
                    if match and re.search(r'\bstorage_shards=' + str(shards) + r'\b', (out/'server.log').read_text()):
                        port = match[1]
                        break
                    if server.poll() is not None:
                        raise RuntimeError('server exited')
                    time.sleep(.1)
                else:
                    raise RuntimeError('startup timeout')
            else:
                command('docker','run','--pull','never','-d','--name',name,*(['--cpuset-cpus','0-3'] if controlled else []),'-p','127.0.0.1::6379',image,'redis-server','--save','','--appendonly','no')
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
            server_pid = server.pid if server is not None else int(command(
                'docker', 'inspect', '--format', '{{.State.Pid}}', name))
            if server_pid <= 0:
                raise RuntimeError('server process unavailable')
            if engine == 'redis' and (Path('/proc') / str(server_pid) / 'comm').read_text().strip() != 'redis-server':
                raise RuntimeError('Redis host PID does not identify redis-server')
            identities = {'server': process_sample(server_pid)}
            server_mask = verify_affinity(server_pid, SERVER_CPUS) if controlled else None
            driver = subprocess.Popen(launch_args([root/'target/release/examples/exp003', '127.0.0.1:'+port, str(clients),str(pipeline),str(percent),str(seconds),str(seed),'--fresh-private-server'], DRIVER_CPUS if controlled else None), stdout=raw, stderr=err)
            if controlled:
                for _ in range(100):
                    if driver.poll() is not None:
                        raise RuntimeError('driver exited before affinity verification')
                    if os.sched_getaffinity(driver.pid) == DRIVER_CPUS:
                        break
                    time.sleep(.01)
                driver_mask = verify_affinity(driver.pid, DRIVER_CPUS)
            else:
                driver_mask = None
            process_previous = {}
            (out/'process-metadata.json').write_text(json.dumps(dict(
                clock_ticks_per_second=os.sysconf('SC_CLK_TCK'),
                page_size=os.sysconf('SC_PAGE_SIZE'), server_pid=server_pid,
                driver_pid=driver.pid, server_affinity=server_mask, driver_affinity=driver_mask, scope='driver-lifetime sampled; not measurement-window isolated')))
            deadline = time.monotonic()+90
            while True:
                s = sample(root)
                s['processes'] = {}
                for role, pid in (('server', server_pid), ('driver', driver.pid)):
                    if role == 'driver' and driver.poll() is not None:
                        s['processes'][role] = {'status': 'exited', 'returncode': driver.returncode}
                        continue
                    try:
                        current = process_sample(pid)
                    except FileNotFoundError:
                        if role == 'driver' and driver.poll() is not None:
                            s['processes'][role] = {'status': 'exited', 'returncode': driver.returncode}
                            continue
                        raise
                    if current['state'] in ('Z', 'X'):
                        if role == 'driver' and driver.poll() is not None:
                            s['processes'][role] = {'status': 'exited', 'returncode': driver.returncode}
                            continue
                        raise RuntimeError(f'{role} unexpectedly exited')
                    if controlled:
                        current['affinity'] = verify_affinity(pid, SERVER_CPUS if role == 'server' else DRIVER_CPUS)
                    initial = identities.setdefault(role, current)
                    if (initial['pid'], initial['start_ticks']) != (current['pid'], current['start_ticks']):
                        raise RuntimeError(f'{role} process identity changed')
                    if role in process_previous:
                        current['cpu_percent_one_core'] = process_delta(process_previous[role], current)
                    process_previous[role] = current
                    s['processes'][role] = current
                samples.write(json.dumps(s)+'\n'); samples.flush()
                guard(s, campaign_baseline if campaign_baseline is not None else baseline)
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
