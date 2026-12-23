# EXP-003: Persistence Characterization

## Status

Completed descriptive experiment; not formal qualification.

- Production revision: `e049db24dccc9a7ddee6ba72816191dc8328d53b`.
- Completed trials: 24.
- Verified graceful recoveries: 18.
- Timed writes: 1,878,430.
- Late acknowledged writes: 199.
- Campaign duration: 718.3 seconds.
- Source and binary integrity checks passed.

## Methodology

Four persistence policies, one and sixteen clients,
three repetitions per configuration, five-second measurement
windows, and forward/reverse/forward execution order.

The Python driver uses 10,000 keys, 256-byte values,
pipeline depth one, and exact value verification.
Persistent trials use fresh private AOF directories and
verify the complete dataset after graceful restart.

## Results

Values are medians across three repetitions.

| Policy | Clients | Writes/s | p50 us | p95 us | p99 us | Spread | AOF MiB | Recovery ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| disabled | 1 | 32,716.0 | 16.41 | 17.75 | 21.25 | 0.41% | 0.00 | N/A |
| disabled | 16 | 28,793.4 | 479.10 | 1146.85 | 1540.08 | 0.06% | 0.00 | N/A |
| never | 1 | 11,990.6 | 68.70 | 72.34 | 88.87 | 0.66% | 22.42 | 385.1 |
| never | 16 | 20,011.0 | 783.77 | 821.89 | 843.83 | 1.64% | 35.27 | 486.6 |
| everysec | 1 | 11,414.6 | 67.89 | 72.74 | 99.58 | 2.28% | 21.49 | 385.1 |
| everysec | 16 | 19,393.0 | 784.17 | 808.31 | 826.30 | 1.20% | 34.28 | 385.1 |
| always | 1 | 482.6 | 2067.36 | 2517.28 | 3614.34 | 22.79% | 3.98 | 181.9 |
| always | 16 | 483.0 | 31321.98 | 55898.53 | 85570.37 | 61.90% | 3.98 | 181.7 |

## Resource observations

- Samples: 802.
- Maximum sampled temperature: 68.0 C.
- Minimum available RAM: 10.51 GiB.
- Minimum available disk: 16.87 GiB.
- Sampled throttle counters unchanged: True.

## Findings and limitations

- Everysec retains approximately 97% of never throughput
  at sixteen clients on this host.
- Always exhibits substantial synchronous-write overhead
  and repetition variability.
- Both always configurations exceed the descriptive
  15% repetition-spread threshold.
- All repetitions are retained; no selective discarding.
- Python client overhead limits direct comparison with
  the separate Rust-client primary experiment.
- Recovery startup timing includes process launch and
  readiness polling; it is not isolated replay latency.
- Smaller AOF files under always reflect fewer writes.
- Graceful recovery does not establish power-loss durability.
- Two earlier always smoke attempts failed during preload.
  A bounded benchmark connection-deadline correction resolved
  the observed failure without production Rust changes.
- Historical failed evidence remains separate.
- Formal benchmark qualification remains incomplete.

## Evidence provenance

- Campaign identifier: `ferrite-m8c4-final-20261223-121654`.
- Source archive SHA-256: `acfabbc847050f1c9148ddee955d0689a320a2ff0af8c86248d56f66fbdf51e4`.
- Summary SHA-256: `339011c54d7114b1328918b2fba5c085992d42b48fe0e72c92ff7997f802ef61`.
- Raw evidence retained privately.
- Benchmark helper imports were cleaned after measurement.
  The original source archive preserves the measured version.
