"""Explicitly synthetic v3 observations and clock."""

from copy import deepcopy

from supervisor.configuration import identity
from supervisor.readiness import scheduled


class Clock:
    def __init__(self):
        self.now = 1_000_000_000

    def __call__(self):
        return self.now

    def sleep(self, seconds):
        self.now += round(seconds * 1_000_000_000)


def split_host(host):
    static = deepcopy(host)
    return static, {key: static.pop(key) for key in (
        "thermal", "frequency_policy", "platform_profile", "power_supply",
        "memory", "disks", "load_1_5_15_minutes")}


def samples(reading, clock=None):
    clock = clock or Clock()
    return list(scheduled(lambda: deepcopy(reading), lambda: None, clock, clock.sleep))


def prepare(campaign, number, reading):
    manifest = campaign.read_frozen()[2]
    rows = samples(reading)
    prefix = campaign.seq
    for row in rows:
        campaign.event("preparation_sample", row)
    _, seal = campaign.seal_preparation(manifest, number, rows, None, prefix)
    end = rows[-1]["end_ns"]
    return {"preparation_sha256": identity(seal), "attempt_ns": end, "start_ns": end,
            "end_ns": end, "admission_ns": end, "status": "PASS"}
