"""Prospective memory-only campaign. No automatic retries or partial publication."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import shutil
import time
from supervisor import command, sample, guard, qualification_guard, cooldown, trial, validate, affinity_preflight

ROWS = ((1, 1, 0), (1, 1, 100), (16, 1, 0), (16, 1, 100), (16, 1, 5), (16, 16, 5))
SECONDS = 10
REPS = 4
IMAGE = 'sha256:02419de7eddf55aa5bcf49efb74e88fa8d931b4d77c07eff8a6b2144472b6952'


def schedule():
    for rep in range(REPS):
        for index in range(len(ROWS)):
            row = (index + rep) % len(ROWS)
            order = ('ferrite', 'redis') if (rep + row) % 2 == 0 else ('redis', 'ferrite')
            for engine in order:
                yield dict(rep=rep, row=row, engine=engine, seed=42+rep,
                           clients=ROWS[row][0], pipeline=ROWS[row][1], percent=ROWS[row][2])


def stability(bins, strict=True):
    if len(bins) != SECONDS or any(type(x) is not int or x <= 0 for x in bins):
        raise ValueError('invalid stability bins')
    mean = statistics.mean(bins)
    q = statistics.quantiles(bins, n=4, method='inclusive')
    result = dict(iqr_fraction=(q[2]-q[0])/mean,
                  half_drift=abs(sum(bins[:5])-sum(bins[5:]))/(5*mean),
                  max_deviation=max(abs(x-mean) for x in bins)/mean)
    if strict and any(result[k] > limit for k, limit in (('iqr_fraction', .10), ('half_drift', .10), ('max_deviation', .25))):
        raise RuntimeError(f'within-window instability: {result}')
    return result


def idle_fraction(a, b):
    def ticks(s):
        return [int(x) for x in s['cpu'].split()[1:9]]
    delta = [y-x for x,y in zip(ticks(a), ticks(b))]
    if len(delta) != 8 or min(delta) < 0 or sum(delta) <= 0:
        raise RuntimeError('invalid host CPU counters')
    return delta[3]/sum(delta)


def admission(root, baseline, path):
    """One bounded recovery window; never retry a measured workload."""
    start = time.monotonic()
    previous = None
    candidate = None
    with path.open('x') as log:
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
            if elapsed >= 120:
                raise RuntimeError('admission recovery timeout')
            recovered = all(v <= baseline['temperatures'][k] + 5000
                            for k, v in current['temperatures'].items())
            if not recovered:
                candidate = None
            elif elapsed >= 5:
                if candidate is None:
                    candidate = current
                elif current['time'] - candidate['time'] >= 2:
                    if idle_fraction(candidate, current) < .75:
                        raise RuntimeError('background CPU load exceeds 25%')
                    return
            time.sleep(1)


def hashes(root):
    paths = command('git','-C',str(root),'ls-files','--cached','--others','--exclude-standard').splitlines()
    paths += ['target/release/ferrite-kv','target/release/examples/exp003']
    return {p:hashlib.sha256((root/p).read_bytes()).hexdigest() for p in paths}


def aggregate(trials):
    expected = list(schedule())
    if len(trials) != len(expected) or any(
            any(t.get(k) != v for k, v in spec.items())
            for t, spec in zip(trials, expected)):
        raise RuntimeError('incomplete or mismatched campaign')
    if sum(t["late"] for t in trials)*2000 > sum(t["operations"] for t in trials):
        raise RuntimeError("campaign late completion fraction exceeds 0.05%")
    summary = []
    for row in range(len(ROWS)):
        for engine in ('ferrite', 'redis'):
            group = [t for t in trials if t['row'] == row and t['engine'] == engine]
            rates = [t['rate'] for t in group]
            median = statistics.median(rates)
            spread = (max(rates)-min(rates))/median
            if spread > .15:
                raise RuntimeError(f'between-trial instability: {row} {engine}')
            latency = {k: statistics.median(t['latency'][k] for t in group)
                       for k in ('batch_p50_upper_ns', 'batch_p95_upper_ns', 'batch_p99_upper_ns')}
            summary.append(dict(row=row, engine=engine, rates=rates, median=median,
                                relative_range=spread, median_trial_latency=latency,
                                resources=[t['resources'] for t in group]))
    return summary


def resources(path):
    samples = [json.loads(line) for line in path.read_text().splitlines()]
    result = {}
    for role in ('server', 'driver'):
        values = [s['processes'][role] for s in samples if 'rss_bytes' in s['processes'][role]]
        if len(values) < 2:
            raise RuntimeError(f'insufficient {role} samples')
        a, b = values[0], values[-1]
        elapsed = b['time'] - a['time']
        ticks = b['cpu_ticks'] - a['cpu_ticks']
        if elapsed <= 0 or ticks < 0:
            raise RuntimeError('invalid resource interval')
        result[role] = dict(sampled_peak_rss_bytes=max(v['rss_bytes'] for v in values),
                            sampled_interval_seconds=elapsed,
                            cpu_percent_one_core=100*ticks/os.sysconf('SC_CLK_TCK')/elapsed)
    return result


def practical_schedule(row):
    return [spec for spec in schedule() if spec['row'] == row and spec['rep'] < 3]


def practical_summary(trials, engines=('ferrite', 'redis')):
    summary = []
    for engine in engines:
        group = [t for t in trials if t['engine'] == engine]
        rates = [t['rate'] for t in group]
        median = statistics.median(rates)
        spread = (max(rates)-min(rates))/median
        stable = all(t['stability'][k] <= limit for t in group for k, limit in
                     (('iqr_fraction', .10), ('half_drift', .10), ('max_deviation', .25)))
        summary.append(dict(engine=engine, rates=rates, median=median, minimum=min(rates),
                            maximum=max(rates), relative_range=spread,
                            variable=not stable or spread > .15,
                            median_trial_latency={k: statistics.median(t['latency'][k] for t in group)
                                for k in group[0]['latency']}))
    return summary


SHARDS = (1, 4, 16, 64)


def shard_schedule():
    # Rotate configurations and alternate workload order across repetitions.
    for rep in range(3):
        for percent in ((0, 5) if rep % 2 == 0 else (5, 0)):
            for index in range(4):
                yield dict(rep=rep, engine='ferrite', seed=42+rep, clients=16,
                           pipeline=1, percent=percent, shards=SHARDS[(index+rep+(2 if percent else 0))%4])


def shard_summary(trials):
    plan = list(shard_schedule())
    if len(trials) != len(plan) or any(any(t.get(k) != v for k,v in spec.items())
                                      for t,spec in zip(trials,plan)):
        raise RuntimeError('incomplete or mismatched shard study')
    result = []
    for percent in (0, 5):
        for shards in SHARDS:
            group = [t for t in trials if t['percent']==percent and t['shards']==shards]
            result.append(dict(percent=percent, shards=shards, **practical_summary(group, engines=('ferrite',))[0]))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--practical-row', type=int, choices=range(len(ROWS)), help='independent descriptive study, zero-based row')
    mode.add_argument('--shard-scaling', action='store_true')
    mode.add_argument('--screen', action='store_true', help='one pair per workload, not primary evidence')
    parser.add_argument('--plan-only', action='store_true')
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[3]
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    plan = [spec for spec in schedule() if not args.screen or spec['rep'] == 0]
    if args.practical_row is not None:
        plan = practical_schedule(args.practical_row)
    if args.shard_scaling:
        plan = list(shard_schedule())
    (out/'schedule.json').write_text(json.dumps(plan, indent=2))
    if args.plan_only:
        print(f'{len(plan)} trials planned; no servers launched')
        return
    result = dict(status="failed", trials=[])
    try:
        run(root, out, plan, result, screen=args.screen, practical=args.practical_row is not None, shard_scaling=args.shard_scaling)
    except BaseException as exc:
        result["error"] = str(exc)
        raise
    finally:
        (out/"result.json").write_text(json.dumps(result, indent=2))


def run(root, out, plan, result, screen=False, practical=False, shard_scaling=False):
    affinity_preflight()
    if root.stat().st_dev != out.stat().st_dev:
        raise RuntimeError("evidence and repository must share monitored filesystem")
    if command('git','-C',str(root),'status','--porcelain'):
        raise RuntimeError('primary campaign requires clean source tree')
    image = None if shard_scaling else command('docker','image','inspect','--format','{{.Id}}','redis:7.4.2-alpine')
    if not shard_scaling and image != IMAGE:
        raise RuntimeError('unexpected Redis image')
    if shutil.disk_usage(root).free < 10*1024**3 or shutil.disk_usage(out).free < 10*1024**3:
        raise RuntimeError('insufficient build or evidence disk space')
    with (out/'build.log').open('w') as log:
        subprocess.run(['cargo','build','--locked','--release','--bin','ferrite-kv','--example','exp003'],
                       cwd=root, env=dict(os.environ, CARGO_TARGET_DIR=str(root/'target')), stdout=log, stderr=subprocess.STDOUT, check=True, timeout=600)
    source = hashes(root)
    manifest = dict(revision=command('git','-C',str(root),'rev-parse','HEAD'), hashes=source,
                    image=image, kernel=command('uname','-sr'), rustc=command('rustc','--version'),
                    cpu=command('lscpu'), affinity=sorted(os.sched_getaffinity(0)),
                    seconds=SECONDS, repetitions=3 if practical or shard_scaling else 1 if screen else REPS, kind='shard-scaling-descriptive' if shard_scaling else 'practical-descriptive' if practical else 'screening-only' if screen else 'primary', server_affinity=[0,1,2,3], driver_affinity=[4,5,6,7], resource_scope='driver lifetime sampled',
                    network='Ferrite native loopback' if shard_scaling else 'Ferrite native loopback; Redis Docker published loopback port')
    (out/'manifest.json').write_text(json.dumps(manifest,indent=2))
    baseline = sample(root)
    (out/'campaign-baseline.json').write_text(json.dumps(baseline, indent=2))
    guard(baseline)
    qualification_guard(baseline,baseline)
    for i, spec in enumerate(plan):
        name = f'{i:02d}-{spec["engine"]}'
        admission(root,baseline,out/f'{name}-admission.jsonl')
        rate = trial(root,out/name,image=image,seconds=SECONDS,qualification=True, campaign_baseline=baseline, controlled=True, shards=spec.get('shards',16),
                     **{k:spec[k] for k in ('engine','clients','pipeline','percent','seed')})
        row = json.loads((out/name/'driver.json').read_text())
        validate(row,spec['clients'],spec['pipeline'],spec['percent'],SECONDS,spec['seed'])
        result['trials'].append(dict(spec,rate=rate,late=row["late_batch_operations"], operations=row["gets"]+row["sets"],stability=stability(row['completion_bins'], strict=not (practical or shard_scaling)),
                                     latency={k:row[k] for k in ('batch_p50_upper_ns','batch_p95_upper_ns','batch_p99_upper_ns')},
                                     resources=resources(out/name/'resources.jsonl')))
        print(name,rate,flush=True)
    cooldown(root,baseline,out/'final-cooldown.jsonl')
    if hashes(root) != source or command('git','-C',str(root),'status','--porcelain'):
        raise RuntimeError('source or binaries changed during campaign')
    if shard_scaling:
        if sum(t['late'] for t in result['trials'])*2000 > sum(t['operations'] for t in result['trials']):
            raise RuntimeError('shard study late completion fraction exceeds 0.05%')
        result.update(status='completed-shard-scaling', summary=shard_summary(result['trials']))
        return
    if practical:
        result.update(status='completed-practical', summary=practical_summary(result['trials']))
        return
    if screen:
        result.update(status='passed-screening')
        return
    summary = aggregate(result['trials'])
    result.update(status='passed-throughput-gates',summary=summary)


if __name__ == '__main__':
    main()
