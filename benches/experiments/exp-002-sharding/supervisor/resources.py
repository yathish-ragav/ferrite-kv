"""Bounded Linux observations and campaign resource safeguards."""

from heapq import nsmallest
from itertools import islice
import os
from pathlib import Path
import platform
import resource
import shutil
import sys

from .configuration import fields, identity, integer, require

UNAVAILABLE = "unavailable"
PROC = Path("/proc")
SYS = Path("/sys")
MAX_SENSOR_FILES = 64
MAX_CPUS = 4096


class ResourceInvalid(ValueError):
    """An observable resource or operator suspension criterion was met."""


def text(path, limit=65536):
    try:
        with path.open("rb") as stream:
            data = stream.read(limit + 1)
        return data.decode("ascii", errors="replace").strip() if len(data) <= limit else UNAVAILABLE
    except OSError:
        return UNAVAILABLE


def kib_fields(path, fields):
    result = dict.fromkeys(fields, UNAVAILABLE)
    for line in text(path).splitlines():
        name, _, value = line.partition(":")
        tokens = value.split()
        if name in result and len(tokens) == 2 and tokens[0].isdigit() and tokens[1] == "kB":
            result[name] = int(tokens[0]) * 1024
    return result


def memory():
    info = kib_fields(PROC / "meminfo", ("MemTotal", "MemAvailable", "SwapTotal", "SwapFree"))
    return dict(zip(("total_bytes", "available_bytes", "swap_total_bytes", "swap_free_bytes"),
                    info.values()))


def disks(paths):
    result = {}
    for name, path in paths.items():
        try:
            usage = shutil.disk_usage(path)
            result[name] = {"path": str(path), "capacity_bytes": usage.total,
                            "available_bytes": usage.free}
        except OSError:
            result[name] = {"path": str(path), "capacity_bytes": UNAVAILABLE,
                            "available_bytes": UNAVAILABLE}
    return result


def sys_values(base, pattern):
    files = sorted(islice(base.glob(pattern), MAX_SENSOR_FILES))
    return {str(path): text(path, 4096) for path in files} or UNAVAILABLE


class Discovery:
    """Bound enumeration separately from the sensor read budget."""

    state = "complete"

    def names(self, directory, *, optional=False):
        try:
            try:
                scan = os.scandir(directory)
            except (FileNotFoundError, NotADirectoryError):
                if optional:
                    return
                raise
            with scan as entries:
                for index, entry in enumerate(entries):
                    if index == MAX_CPUS:
                        self.state = "unknown"
                        break
                    yield entry.name
        except OSError:
            # Entries yielded before an enumeration failure still carry evidence.
            self.state = "unknown"


def throttle_counters():
    base = SYS / "devices/system/cpu"
    scan = Discovery()
    cpus = sorted(name for name in scan.names(base) if name.startswith("cpu"))
    counts = {}
    for cpu in cpus:
        directory = base / cpu / "thermal_throttle"
        # The cpu* glob also covers siblings such as cpufreq without a throttle directory.
        entries = scan.names(directory, optional=not cpu[3:].isdigit())
        matches = (name for name in entries if name.endswith("_throttle_count"))
        # Select before reading, independently of filesystem enumeration order.
        for name in nsmallest(MAX_SENSOR_FILES + 1 - len(counts), matches):
            if len(counts) == MAX_SENSOR_FILES:
                return counts, "truncated"
            path = directory / name
            counts[str(path)] = text(path, 4096)
    return counts or UNAVAILABLE, scan.state


def thermal_zones():
    base = SYS / "class/thermal"
    scan = Discovery()
    matches = (name for name in scan.names(base) if name.startswith("thermal_zone"))
    names = nsmallest(MAX_SENSOR_FILES + 1, matches)
    state = "truncated" if len(names) > MAX_SENSOR_FILES else scan.state
    zones = [base / name for name in names[:MAX_SENSOR_FILES]]

    def readings(attribute):
        return {str(zone / attribute): text(zone / attribute, 4096) for zone in zones} or UNAVAILABLE

    return {"zone_type": readings("type"), "millidegree_celsius": readings("temp"),
            "zone_discovery": state}


def validate_thermal(thermal, discovery, *, zones=False):
    keys = "millidegree_celsius zone_type hwmon_millidegree_celsius throttle_event_counts"
    extension = " throttle_discovery" if discovery else ""
    fields(thermal, keys + extension + (" zone_discovery" if zones else ""), "thermal observations")
    for key in keys.split():
        values = thermal[key]
        require(values == UNAVAILABLE or (type(values) is dict and len(values) <= MAX_SENSOR_FILES and
                all(type(item) is str for item in values.values())), "invalid thermal observations")

    def check_state(kind, *maps):
        state = thermal[kind + "_discovery"]
        require(state in ("complete", "truncated", "unknown"), f"invalid {kind} discovery")
        require(state != "truncated" or all(type(thermal[key]) is dict and
                len(thermal[key]) == MAX_SENSOR_FILES for key in maps), f"inconsistent {kind} truncation")

    if discovery:
        check_state("throttle", "throttle_event_counts")
    if zones:
        check_state("zone", "zone_type", "millidegree_celsius")


def thermal(*, pilot=True):
    counts, state = throttle_counters()
    readings = {
        "hwmon_millidegree_celsius": sys_values(SYS / "class/hwmon", "hwmon*/temp*_input"),
        "throttle_event_counts": counts,
    }
    if pilot:
        readings.update(thermal_zones())
        readings["throttle_discovery"] = state
    else:
        readings["millidegree_celsius"] = sys_values(SYS / "class/thermal", "thermal_zone*/temp")
        readings["zone_type"] = sys_values(SYS / "class/thermal", "thermal_zone*/type")
    return readings


POWER = {key: key for key in ("type", "online", "status")}
FREQUENCY = {"governor": "scaling_governor", "driver": "scaling_driver",
             "minimum_khz": "scaling_min_freq", "maximum_khz": "scaling_max_freq"}


def control_inventory(base, prefix, attributes, pilot):
    if not pilot:
        return {key: sys_values(base, f"{prefix}*/{attr}") for key, attr in attributes.items()}
    scan = Discovery()
    matches = (name for name in scan.names(base) if name.startswith(prefix))
    names = nsmallest(MAX_SENSOR_FILES + 1, matches)
    state = "truncated" if len(names) > MAX_SENSOR_FILES else scan.state
    directories = [base / name for name in names[:MAX_SENSOR_FILES]]
    result = {"discovery": state}
    for key, attr in attributes.items():
        result[key] = {str(d / attr): text(d / attr, 4096) for d in directories} or UNAVAILABLE
    return result


def power(*, pilot=True):
    return control_inventory(SYS / "class/power_supply", "", POWER, pilot)


def topology():
    base = SYS / "devices/system/cpu"
    cpus = list(islice(base.glob("cpu[0-9]*"), MAX_CPUS + 1))
    if not cpus or len(cpus) > MAX_CPUS:
        return UNAVAILABLE
    packages = set()
    cores = set()
    for cpu in cpus:
        socket = text(cpu / "topology/physical_package_id")
        core = text(cpu / "topology/core_id")
        if not socket.isdecimal() or not core.isdecimal():
            return UNAVAILABLE
        packages.add(socket)
        cores.add((socket, core))
    return {"physical_packages": len(packages), "physical_cores": len(cores),
            "present_logical_cpus": len(cpus)}


def cgroups():
    memberships = text(PROC / "self/cgroup")
    mountinfo = text(PROC / "self/mountinfo")
    mounts = [line.split() for line in mountinfo.splitlines()]
    limits = {}
    names = {
        "": ("cpu.max", "cpuset.cpus.effective", "memory.max", "memory.high",
             "memory.swap.max", "pids.max"),
        "cpu": ("cpu.cfs_quota_us", "cpu.cfs_period_us"),
        "cpuset": ("cpuset.cpus",),
        "memory": ("memory.limit_in_bytes", "memory.memsw.limit_in_bytes"),
        "pids": ("pids.max",),
    }
    for entry in memberships.splitlines():
        parts = entry.split(":", 2)
        if len(parts) != 3:
            continue
        _, controllers, membership = parts
        for mount in mounts:
            separator = mount.index("-") if "-" in mount else len(mount)
            if separator < 6 or len(mount) <= separator + 3:
                continue
            kind, options = mount[separator + 1], mount[separator + 3].split(",")
            active = controllers.split(",")
            if not ((kind == "cgroup2" and not controllers) or
                    (kind == "cgroup" and any(name in options for name in active))):
                continue
            root, mountpoint = Path(mount[3]), Path(mount[4])
            if "\\" in str(root) or "\\" in str(mountpoint) or ".." in Path(membership).parts:
                continue
            try:
                relative = Path(membership).relative_to(root)
            except ValueError:
                continue
            leaf = mountpoint / relative
            for level in islice((leaf, *leaf.parents), len(relative.parts) + 1):
                for controller in active:
                    for name in names.get(controller, ()):
                        path = level / name
                        limits[str(path)] = text(path, 4096)
    return {"membership": memberships, "limits": limits or UNAVAILABLE}


def process_limits():
    result = {}
    for name in sorted(item for item in dir(resource) if item.startswith("RLIMIT_")):
        try:
            limits = resource.getrlimit(getattr(resource, name))
            result[name] = ["unlimited" if value == resource.RLIM_INFINITY else value for value in limits]
        except (OSError, ValueError):
            result[name] = UNAVAILABLE
    return result


def load():
    try:
        return [format(value, ".3f") for value in os.getloadavg()]
    except OSError:
        return UNAVAILABLE


def frequency_policy(*, pilot=True):
    return control_inventory(SYS / "devices/system/cpu/cpufreq", "policy", FREQUENCY, pilot)


def control_maps(reading, attributes):
    fields(reading, " ".join(attributes) + " discovery", "control inventory")
    state = reading["discovery"]
    require(state in ("complete", "truncated", "unknown"), "invalid control discovery")
    inventory = None
    complete = state == "complete"
    for key, attr in attributes.items():
        values = reading[key]
        if values == UNAVAILABLE:
            values = {}
        require(type(values) is dict and len(values) <= MAX_SENSOR_FILES, "invalid control readings")
        require(state != "truncated" or len(values) == MAX_SENSOR_FILES, "inconsistent control truncation")
        parents = set()
        for path, raw in values.items():
            require(type(path) is str and type(raw) is str, "invalid control reading")
            source = Path(path)
            require(source.is_absolute() and source.name == attr and str(source) == path
                    and ".." not in source.parts, "invalid control path")
            parents.add(source.parent)
            # All device types matter. Only Mains devices require online,
            # checked during reduction. Battery status is diagnostic.
            if key not in ("status", "online") and (not raw or raw == UNAVAILABLE or
                    raw != raw.strip() or not raw.isascii() or not raw.isprintable()):
                complete = False
        if inventory is None:
            inventory = parents
        if not parents or parents != inventory:
            complete = False
    if not complete:
        return dict.fromkeys(attributes, UNAVAILABLE)
    return {key: reading[key] for key in attributes}


def controls(frequency, supply, profile):
    settings = control_maps(frequency, FREQUENCY)
    sources = control_maps(supply, POWER)
    return legacy_controls(settings, sources, profile) | {
        "frequency_discovery": frequency["discovery"], "power_discovery": supply["discovery"]}


def legacy_controls(frequency, supply, profile):
    """Bound repeated observations by hashing readable policy settings."""
    complete = all(type(values) is dict and values and
                   all(type(v) is str and v not in ("", UNAVAILABLE) for v in values.values())
                   for values in frequency.values())
    if complete:
        # Every policy must supply all four attributes, including numeric limits.
        groups = [{Path(path).parent for path in values} for values in frequency.values()]
        complete = all(group == groups[0] for group in groups) and all(
            v.isascii() and v.isdecimal() and len(v) <= 12
            for key in ("minimum_khz", "maximum_khz") for v in frequency[key].values())
    types, online = supply["type"], supply["online"]
    mains = UNAVAILABLE
    if type(types) is dict and type(online) is dict:
        states = [online.get(str(Path(path).with_name("online"))) for path, kind in types.items()
                  if kind == "Mains" and Path(path).name]
        if states and all(state in ("0", "1") for state in states):
            mains = "online" if "1" in states else "offline"
    return {"frequency_sha256": identity(frequency) if complete else UNAVAILABLE,
            "mains": mains, "platform_profile": profile}


def platform_profile():
    return text(SYS / "firmware/acpi/platform_profile")


def static_host(server_workers, driver_workers):
    model = UNAVAILABLE
    for line in text(PROC / "cpuinfo", 1024 * 1024).splitlines():
        key, _, value = line.partition(":")
        if key.strip() in ("model name", "Hardware"):
            model = value.strip()
            break
    try:
        affinity = sorted(os.sched_getaffinity(0))
    except (AttributeError, OSError):
        affinity = UNAVAILABLE
    return {
        "os": platform.system(), "kernel": platform.release(), "architecture": platform.machine(),
        "os_release": text(Path("/etc/os-release"), 4096), "cpu_model": model,
        "logical_cpus": os.cpu_count() or UNAVAILABLE, "physical_topology": topology(),
        "affinity_cpu_ids": affinity, "byte_order": sys.byteorder,
        "limits": process_limits(),
        "cgroups": cgroups(), "server_workers_requested": server_workers,
        "driver_workers_scheduled": sorted(set(driver_workers)),
    }


def environment(paths, *, pilot=True):
    return {"frequency_policy": frequency_policy(pilot=pilot), "power_supply": power(pilot=pilot),
            "disks": disks(paths), "memory": memory(), "thermal": thermal(pilot=pilot),
            "load_1_5_15_minutes": load()}


def host(paths, server_workers, driver_workers, *, pilot=False):
    return static_host(server_workers, driver_workers) | environment(paths, pilot=pilot)


def process_rss(child):
    if child is None or child.poll() is not None:
        return UNAVAILABLE
    return kib_fields(PROC / str(child.pid) / "status", ("VmRSS",))["VmRSS"]


def sample(paths, server=None, driver=None, *, pilot=False):
    return {"disks": disks(paths), "memory": memory(), "server_sampled_rss_bytes": process_rss(server),
            "driver_sampled_rss_bytes": process_rss(driver), "thermal": thermal(pilot=pilot),
            "load_1_5_15_minutes": load()}


def require_resources(observation, policy, suspend_file):
    if os.path.lexists(suspend_file):
        raise ResourceInvalid("operator suspension marker present")
    for name, disk in observation["disks"].items():
        free = disk["available_bytes"]
        if type(free) is not int or free < policy["disk_floor_bytes"]:
            raise ResourceInvalid(f"{name} free disk unavailable or below the configured floor")
    floor = policy["minimum_available_memory_bytes"]
    available = observation["memory"]["available_bytes"]
    if floor is not None and (type(available) is not int or available < floor):
        raise ResourceInvalid("available memory unavailable or below the configured floor")


def observed_bytes(value, label):
    if value != "unavailable":
        integer(value, label)


def observe_resources(disks, memory):
    require(type(disks) is dict and {"output", "repository"} <= disks.keys() <=
            {"output", "repository", "build_target"}, "invalid disk observations")
    for sample in disks.values():
        fields(sample, "path capacity_bytes available_bytes", "disk observation")
        require(type(sample["path"]) is str and sample["path"].strip(), "invalid disk path")
        require(Path(sample["path"]).is_absolute(), "disk observation path must be absolute")
        for key in ("capacity_bytes", "available_bytes"):
            observed_bytes(sample[key], key)
        if type(sample["capacity_bytes"]) is int and type(sample["available_bytes"]) is int:
            require(sample["available_bytes"] <= sample["capacity_bytes"], "inconsistent disk capacity")
    fields(memory, "total_bytes available_bytes swap_total_bytes swap_free_bytes", "memory observation")
    for key, value in memory.items():
        observed_bytes(value, key)
