"""Strict JSON and the frozen experiment configuration."""

import hashlib
import json

CONFIG_SCHEMA = "exp002-config-v1"
U64 = (1 << 64) - 1
GIB = 1 << 30
MIB = 1 << 20
SHARDS = (1, 4, 16, 64)
CLIENTS = (1, 16, 64, 128)
MIXES = ("100/0", "95/5", "50/50")
DISTRIBUTIONS = ("uniform", "hot")
BLOCK_SEEDS = {
    "pilot": (200200,),
    "primary": (200201, 200202, 200203, 200204, 200205),
    "smoke": (200200,),
}
DEFAULTS = {"pilot": (5, 10), "primary": (5, 20), "smoke": (0, 0)}
DEFAULT_RESOURCES = {
    "disk_floor_bytes": 3 * GIB,
    "preferred_primary_free_bytes": 10 * GIB,
    "planning_evidence_bytes": 250 * MIB,
    "minimum_available_memory_bytes": None,
    "sample_interval_seconds": 1,
}
CONFIG_LIMIT = 65536


class Invalid(ValueError):
    """A strict input or evidence contract was violated."""


def require(condition, reason):
    if not condition:
        raise Invalid(reason)


def fields(value, names, label):
    require(type(value) is dict and set(value) == set(names.split()),
            f"{label} has missing or unknown fields")
    return value


def integer(value, label, low=0, high=U64):
    require(type(value) is int and low <= value <= high, f"{label} is outside its integer domain")
    return value


def exact(actual, expected, label):
    require(type(actual) is type(expected), f"{label} type mismatch")
    if type(expected) is dict:
        require(actual.keys() == expected.keys(), f"{label} field mismatch")
        for key, value in expected.items():
            exact(actual[key], value, label)
    elif type(expected) in (list, tuple):
        require(len(actual) == len(expected), f"{label} length mismatch")
        for left, right in zip(actual, expected):
            exact(left, right, label)
    else:
        require(actual == expected, f"{label} mismatch")


def strict_json(data):
    def pairs(items):
        result = {}
        for key, value in items:
            require(key not in result, "duplicate JSON member")
            result[key] = value
        return result

    def number(value):
        require(len(value) <= 20, "oversized JSON integer")
        return int(value)

    def reject(_):
        raise Invalid("non-integer JSON number")

    try:
        return json.loads(data.decode("utf-8"), object_pairs_hook=pairs,
                          parse_int=number, parse_float=reject, parse_constant=reject)
    except (UnicodeError, json.JSONDecodeError, RecursionError) as error:
        raise Invalid("invalid UTF-8 JSON") from error


def read_json(path, limit=CONFIG_LIMIT):
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    require(len(data) <= limit, f"{path.name} exceeds its size limit")
    return strict_json(data)


def canonical(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True,
                       allow_nan=False) + "\n").encode("ascii")


def identity(value):
    return hashlib.sha256(canonical(value)).hexdigest()


def default_config(mode):
    warmup, measurement = DEFAULTS[mode]
    return {
        "schema": CONFIG_SCHEMA,
        "campaign_mode": mode,
        "schedule_seed": 200299 if mode == "primary" else 200200,
        "block_seeds": list(BLOCK_SEEDS[mode]),
        "warmup_seconds": warmup,
        "measurement_seconds": measurement,
        "cooldown_seconds": 0 if mode == "smoke" else 5,
        "server_workers": 16,
        "driver_workers": 4,
        "resources": DEFAULT_RESOURCES.copy(),
    }


def validate(config):
    fields(config, "schema campaign_mode schedule_seed block_seeds warmup_seconds "
           "measurement_seconds cooldown_seconds server_workers driver_workers resources", "configuration")
    exact(config["schema"], CONFIG_SCHEMA, "configuration schema")
    mode = config["campaign_mode"]
    require(type(mode) is str and mode in DEFAULTS, "unsupported campaign mode")
    defaults = default_config(mode)
    seeds = config["block_seeds"]
    require(type(seeds) is list and len(seeds) == len(BLOCK_SEEDS[mode]), "invalid block seeds")
    for seed, expected in zip(seeds, BLOCK_SEEDS[mode]):
        exact(integer(seed, "block seed"), expected, "frozen block seed")
    for key in defaults.keys() - {"schema", "campaign_mode", "block_seeds", "resources"}:
        exact(config[key], defaults[key], f"frozen {key}")
    limits = fields(config["resources"], "disk_floor_bytes preferred_primary_free_bytes "
                    "planning_evidence_bytes minimum_available_memory_bytes sample_interval_seconds",
                    "resource policy")
    integer(limits["disk_floor_bytes"], "disk floor", 3 * GIB)
    exact(limits["preferred_primary_free_bytes"], 10 * GIB, "provisional primary disk margin")
    exact(limits["planning_evidence_bytes"], 250 * MIB, "provisional evidence budget")
    require(limits["disk_floor_bytes"] <= limits["preferred_primary_free_bytes"],
            "disk floor exceeds the planning margin")
    if limits["minimum_available_memory_bytes"] is not None:
        integer(limits["minimum_available_memory_bytes"], "available memory floor", 1)
    integer(limits["sample_interval_seconds"], "resource sample interval", 1, 10)
    return config
