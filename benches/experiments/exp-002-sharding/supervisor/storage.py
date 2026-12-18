"""Retained evidence accounting and conservative output-filesystem admission."""

from dataclasses import dataclass
import os
import stat

from .configuration import fields, integer, exact, require
from .resources import ResourceInvalid

SCHEMA = "exp002-retained-storage-v1"
LINE_LIMIT = 65536
EVENT_LIMIT = 16384
REPORT_RESERVATION = 3 * (1 << 20)
LOG_ALLOWANCE = 65536
SAMPLE_COUNT_LIMIT = 256
SAMPLE_BYTES = SAMPLE_COUNT_LIMIT * LINE_LIMIT
# Metadata, outcome, checksums, two event rows and one accepted-run row.
# Outcome and the three non-report streams reserve space even on failure.
FAILURE_DIAGNOSTICS = LINE_LIMIT + 3 * LOG_ALLOWANCE
ATTEMPT_RESERVE = REPORT_RESERVATION + SAMPLE_BYTES + FAILURE_DIAGNOSTICS + 5 * LINE_LIMIT
TERMINAL_RESERVE = 2 * LINE_LIMIT  # session_end and seal
SESSION_OPEN_RESERVE = LINE_LIMIT
# Each scheduled observation is one event. The terminal preparation event
# and its exclusive prefix seal must fit even when observation stops early.
PREPARATION_COUNT = 25
PREPARATION_RESERVE = (PREPARATION_COUNT + 2) * LINE_LIMIT
REPLACEMENT_RESERVE = LINE_LIMIT
# An attempt has eight files and at most two new directories. Include slack
# for journal tails, temporary publication, directory blocks and metadata.
FILESYSTEM_SLACK = 1 << 20
MAX_ENTRIES = 16 * EVENT_LIMIT
MAX_DEPTH = 4


class StorageSuspended(ResourceInvalid):
    """A boundary failed to reserve space for the next publication."""


@dataclass(frozen=True)
class Retained:
    logical_bytes: int
    allocated_bytes: int


def policy(budget):
    return validate_policy({"schema": SCHEMA, "budget_bytes": budget})


def validate_policy(value):
    fields(value, "schema budget_bytes", "retained storage policy")
    exact(value["schema"], SCHEMA, "retained storage schema")
    integer(value["budget_bytes"], "retained evidence budget", 1)
    return value


def inventory(root):
    """Snapshot a bounded tree of unique regular files on the output filesystem."""
    root_stat = root.lstat()
    require(stat.S_ISDIR(root_stat.st_mode), "campaign root must be a directory")
    entries = {}

    def visit(path, depth, info):
        require(len(entries) < MAX_ENTRIES and depth <= MAX_DEPTH,
                "campaign inventory exceeds its bounds")
        require(info.st_dev == root_stat.st_dev, "campaign spans multiple filesystems")
        is_directory = stat.S_ISDIR(info.st_mode)
        require(is_directory or (stat.S_ISREG(info.st_mode) and info.st_nlink == 1),
                "campaign contains a symlink, special file or shared hard link")
        entries[path.relative_to(root)] = info
        if is_directory:
            with os.scandir(path) as children:
                for child in children:
                    visit(path / child.name, depth + 1, child.stat(follow_symlinks=False))

    visit(root, 0, root_stat)
    return entries


def retained(entries):
    return Retained(sum(info.st_size for info in entries.values() if stat.S_ISREG(info.st_mode)),
                    sum(info.st_blocks * 512 for info in entries.values()))


def physical_reserve(path, logical):
    info = os.statvfs(path)
    return logical + FILESYSTEM_SLACK + 32 * max(info.f_frsize, info.f_bsize)


def check_free(path, available, floor, logical):
    if type(available) is not int or available < floor + physical_reserve(path, logical):
        raise StorageSuspended("output free disk cannot cover the floor and publication reserve")


def admit(path, policy, used, available, floor, reserve):
    if used.logical_bytes > policy["budget_bytes"]:
        raise StorageSuspended("existing retained evidence exceeds the frozen campaign budget")
    if reserve > policy["budget_bytes"] - used.logical_bytes:
        raise StorageSuspended("remaining campaign budget cannot cover the publication reserve")
    check_free(path, available, floor, reserve)
