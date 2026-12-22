# EXP-003 — Final-server evaluation

Initial correctness fixture only. EXP-002 remains unchanged. The Python
fixture is not a timed load generator and must not be used to report
throughput or latency. The timed driver and supervised campaign are pending.

Run unit tests with `python3 -B -m unittest discover -s
benches/experiments/exp-003-final-server -q` from the repository root.

`smoke.py --port PORT --fresh-private-server` requires an exclusively owned,
new, empty, loopback-only server. It writes 10,000 binary-safe keys and leaves
them in the disposable instance. Never point it at a shared server. It checks
all final values, reply types, and cardinality, with pipeline depths 1 and 16.
It does not establish concurrent correctness, TTL, durability or performance.
