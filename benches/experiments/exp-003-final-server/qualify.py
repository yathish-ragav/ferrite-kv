"""Prospective sustained qualification only; never publish these as primary results."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics
from supervisor import command, sample, guard, qualification_guard, cooldown, trial


def schedule():
    for rep in range(2):
        for engine in (('ferrite', 'redis') if rep == 0 else ('redis', 'ferrite')):
            yield rep, engine, 42 + rep


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[3]
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    image = command('docker', 'image', 'inspect', '--format', '{{.Id}}', 'redis:7.4.2-alpine')
    if image != 'sha256:02419de7eddf55aa5bcf49efb74e88fa8d931b4d77c07eff8a6b2144472b6952':
        raise RuntimeError('unexpected Redis image')
    paths = command('git', '-C', str(root), 'ls-files', '--cached', '--others', '--exclude-standard').splitlines()
    hashes = {p: hashlib.sha256((root/p).read_bytes()).hexdigest() for p in paths if (root/p).is_file()}
    for p in ('target/release/ferrite-kv', 'target/release/examples/exp003'):
        hashes[p] = hashlib.sha256((root/p).read_bytes()).hexdigest()
    manifest = dict(kind='qualification-only', revision=command('git','-C',str(root),'rev-parse','HEAD'),
                    status=command('git','-C',str(root),'status','--porcelain'), hashes=hashes,
                    image=image, rustc=command('rustc','--version'), kernel=command('uname','-sr'),
                    schedule=list(schedule()), clients=16, pipeline=16, set_percent=5, seconds=10)
    (out/'manifest.json').write_text(json.dumps(manifest, indent=2))
    rates = {'ferrite': [], 'redis': []}
    result = {'status': 'failed', 'rates': rates}
    try:
        baseline = sample(root)
        guard(baseline)
        qualification_guard(baseline, baseline)
        for rep, engine, seed in schedule():
            cooldown(root, baseline, out/f'{rep}-{engine}-cooldown.jsonl')
            rate = trial(root, out/f'{rep}-{engine}', engine, 16, 16, 5, seed, 10, image, qualification=True, campaign_baseline=baseline)
            rates[engine].append(rate)
            print(engine, rate, flush=True)
        cooldown(root, baseline, out/'final-cooldown.jsonl')
        spread = {k: (max(v)-min(v))/statistics.median(v) for k,v in rates.items()}
        result['relative_range'] = spread
        if any(v > .15 for v in spread.values()):
            raise RuntimeError('between-trial range exceeds 15% of median')
        result['status'] = 'passed-screening'
    except BaseException as exc:
        result['error'] = str(exc)
        raise
    finally:
        (out/'qualification.json').write_text(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
