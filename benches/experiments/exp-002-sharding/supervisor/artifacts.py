"""Exclusive campaign storage, durable journals and replayable attempt state."""

from contextlib import contextmanager
from dataclasses import dataclass, field
import fcntl
import hashlib
import os
from pathlib import Path
import re
import stat
import tempfile
from uuid import uuid4

from . import DRIVER_SCHEMA, RESULTS_SCHEMA
from .configuration import canonical, exact, fields, identity, integer, require, strict_json, validate
from .lifecycle import STREAMS, readiness
from .provenance import runtime_settings, sha256
from .qualification import POLICY, POLICY_V1, PREPARATION, validate_binding
from .readiness import COUNT, DENIED, preparation_record, validate_controls, validate_launch
from .resources import validate_thermal
from .schedule import generate, verify
from .storage import (EVENT_LIMIT as MAX_EVENTS, LINE_LIMIT as MAX_LINE, SAMPLE_BYTES, SAMPLE_COUNT_LIMIT,
                      PREPARATION_RESERVE, SESSION_OPEN_RESERVE, TERMINAL_RESERVE,
                      admit, inventory, policy, retained, validate_policy)
from .validation import REPORT_LIMIT, invocation, validate_report

FROZEN = ("configuration.json", "manifest.json", "schedule.json")
ATTEMPT_FILES = ("metadata.json", "outcome.json", "resources.jsonl", *STREAMS)
STATUSES = frozenset(("valid", "correctness_failure", "execution_failure", "invalid_driver_report",
                      "provenance_mismatch", "resource_invalid", "timeout", "interrupted",
                      "incomplete", "cleanup_failure"))
SESSION_STATUSES = STATUSES | {"storage_suspended"}
READINESS_STATUSES = frozenset(DENIED.values())
MAX_FROZEN = 4 * (1 << 20)
ZERO_HASH = "0" * 64
SAFE_ID = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9-]{0,127}")


def sync_directory(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def mkdir(path):
    path.mkdir(mode=0o700)
    sync_directory(path.parent)


def publish(path, data):
    """Publish a fully fsynced file atomically and fail if the name already exists."""
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".publish-", delete=False) as stream:
        temporary = Path(stream.name)
        try:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
            os.link(temporary, path)
        finally:
            temporary.unlink()
        sync_directory(path.parent)


def append(path, record):
    raw = canonical(record)
    require(len(raw) <= MAX_LINE, "journal record exceeds bound")
    with path.open("ab") as stream:
        stream.write(raw)
        stream.flush()
        os.fsync(stream.fileno())


def regular(path):
    require(stat.S_ISREG(path.lstat().st_mode), f"expected regular file {path.name}")
    return path


def directory(path):
    require(stat.S_ISDIR(path.lstat().st_mode), f"expected directory {path.name}")
    return path


def document(path, limit=MAX_LINE):
    with regular(path).open("rb") as stream:
        raw = stream.read(limit + 1)
    require(len(raw) <= limit, f"{path.name} exceeds its bound")
    result = strict_json(raw)
    require(raw == canonical(result), f"{path.name} is not canonical or is incomplete")
    return result


def records(path):
    with regular(path).open("rb") as stream:
        for index in range(MAX_EVENTS + 1):
            raw = stream.readline(MAX_LINE + 1)
            if not raw:
                return
            require(index < MAX_EVENTS and len(raw) <= MAX_LINE and raw.endswith(b"\n"),
                    f"oversized or incomplete {path.name} journal")
            value = strict_json(raw)
            require(type(value) is dict and raw == canonical(value), f"noncanonical {path.name} row")
            yield value


def checksums(path, names):
    return "".join(f"{sha256(regular(path / name))}  {name}\n" for name in sorted(names)).encode("ascii")


def verify_checksums(path, names):
    expected = checksums(path, names)
    with regular(path / "SHA256SUMS").open("rb") as stream:
        actual = stream.read(len(expected) + 1)
    require(actual == expected, f"checksum mismatch in {path.name}")
    return hashlib.sha256(actual).hexdigest()


def empty_file(path):
    publish(path, b"")


def allowed_id(value):
    require(type(value) is str and SAFE_ID.fullmatch(value), "invalid evidence identifier")
    return value


@dataclass
class History:
    rows: dict
    generation: dict = field(default_factory=dict)
    counts: dict = field(default_factory=dict)
    accepted: set = field(default_factory=set)
    seen: set = field(default_factory=set)
    last: dict | None = None
    pending: dict | None = None
    replacement: str | None = None
    session: int = 0
    open_session: bool = False
    final_status: str | None = None
    failed_in_session: bool = False
    preparation_results: list = field(default_factory=list)
    guards: list = field(default_factory=list)

    def current_generation(self, group):
        return self.generation.get(group, 1)

    def complete(self, row):
        return (row["logical_run_id"], self.current_generation(row["group_id"])) in self.accepted

    def remaining(self):
        if self.replacement:
            yield from (row for row in self.rows.values()
                        if row["group_id"] == self.replacement and not self.complete(row))
        yield from (row for row in self.rows.values()
                    if row["group_id"] != self.replacement and not self.complete(row))

    def attempt(self, row):
        logical = row["logical_run_id"]
        return {"logical_run_id": logical, "group_id": row["group_id"],
                "attempt_id": f"a{self.counts.get(logical, 0) + 1:04d}",
                "generation": self.current_generation(row["group_id"])}

    def can_replace(self, group):
        require(self.last is not None and self.last["status"] == "resource_invalid" and
                self.last["attempt"]["group_id"] == group and
                self.last["attempt"]["generation"] == self.current_generation(group),
                "replacement requires the active resource-invalid matched group")
        return self.current_generation(group)

    def resumable(self):
        require(not self.open_session and self.pending is None,
                "incomplete/unknown outcome; operator must verify ownership and investigate")
        require(self.final_status in (None, "valid", "resource_invalid", "interrupted", "storage_suspended"),
                "campaign stopped for investigation; execution resume is blocked")
        require(not self.last or self.last["status"] in ("valid", "resource_invalid", "interrupted"),
                "attempt stopped for investigation; execution resume is blocked")

    def start_session(self, number):
        self.resumable()
        exact(number, self.session + 1, "session sequence")
        self.session = number
        self.open_session = True
        self.final_status = None
        self.failed_in_session = False


class Campaign:
    def __init__(self, path):
        self.path = path
        self.events = path / "events.jsonl"
        self.runs = path / "runs.jsonl"
        self.attempts = path / "attempts"
        self.seals = path / "seals"
        self.suspend = path / "SUSPEND"
        self.seq = 0
        self.event_hash = ZERO_HASH
        self.run_hash = ZERO_HASH
        self.run_count = 0
        self.storage_policy = None
        self.qualification = None

    @classmethod
    def initialize(cls, parent, config, schedule, provenance, host, storage_policy=None, available=None,
                   qualification=None):
        campaign_id = f"{schedule['plan_id']}-{uuid4().hex}"
        if qualification is not None:
            campaign_id = qualification["approval"]["campaign_id"]
        path = parent / campaign_id
        if storage_policy is None:
            storage_policy = policy(config["resources"]["planning_evidence_bytes"])
        manifest = {
            "schema": RESULTS_SCHEMA, "driver_schema": DRIVER_SCHEMA,
            "campaign_id": campaign_id, "performance_eligible": False,
            "campaign_mode": config["campaign_mode"], "provenance": provenance, "host": host,
            "storage_policy": validate_policy(storage_policy),
        }
        if qualification is not None:
            if qualification["policy"] == POLICY:
                manifest["baseline"] = PREPARATION["baseline"]
            manifest["qualification"] = qualification
            validate_binding(manifest, config, schedule)
            exact(str(path), qualification["approval"]["destination"], "approved destination")
        frozen = {name: canonical(value) for name, value in
                  (("manifest.json", manifest), ("configuration.json", config), ("schedule.json", schedule))}
        require(len(frozen["manifest.json"]) <= MAX_FROZEN and
                len(frozen["schedule.json"]) <= MAX_FROZEN and
                len(frozen["configuration.json"]) <= MAX_LINE, "frozen evidence exceeds its bound")
        if available is not None:
            admit(parent, storage_policy, retained({}), available,
                  config["resources"]["disk_floor_bytes"], sum(map(len, frozen.values())) +
                  MAX_LINE + SESSION_OPEN_RESERVE + TERMINAL_RESERVE +
                  (PREPARATION_RESERVE if "baseline" in manifest else 0))
        mkdir(path)
        campaign = cls(path)
        campaign.storage_policy = storage_policy
        campaign.qualification = qualification
        for child in (campaign.attempts, campaign.seals):
            mkdir(child)
        for child in (path / ".lock", campaign.events, campaign.runs):
            empty_file(child)
        for name, data in frozen.items():
            publish(path / name, data)
        publish(path / "SHA256SUMS", checksums(path, FROZEN))
        return campaign

    @contextmanager
    def lock(self, shared=False):
        with regular(self.path / ".lock").open("rb") as lock:
            fcntl.flock(lock, (fcntl.LOCK_SH if shared else fcntl.LOCK_EX) | fcntl.LOCK_NB)
            try:
                yield
            finally:
                fcntl.flock(lock, fcntl.LOCK_UN)

    def attempt_path(self, attempt):
        return self.attempts / allowed_id(attempt["logical_run_id"]) / allowed_id(attempt["attempt_id"])

    def event_record(self, kind, data):
        return {"sequence": self.seq + 1, "previous_sha256": self.event_hash,
                "kind": kind, "data": data}

    def event(self, kind, data):
        require(self.seq < MAX_EVENTS, "campaign journal limit reached")
        record = self.event_record(kind, data)
        append(self.events, record)
        self.seq += 1
        self.event_hash = identity(record)

    def storage_boundary(self, boundary):
        if self.qualification is not None:
            boundary = boundary | {"qualification_sha256": identity(self.qualification)}
        if self.storage_policy is None:
            return boundary
        return boundary | {"storage_policy_sha256": identity(self.storage_policy)}

    def session_start(self, number, boundary):
        self.event("session_start", {"session": number, "boundary": self.storage_boundary(boundary)})

    def session_end(self, number, status, reason, boundary):
        self.event("session_end", {"session": number, "status": status, "reason": reason,
                                   "boundary": self.storage_boundary(boundary)})
        self.seal(f"s{number:04d}.json")

    def seal(self, name):
        seal = {"events": self.seq, "events_chain_head": self.event_hash,
                "runs": self.run_count, "runs_chain_head": self.run_hash,
                "events_sha256": sha256(self.events), "runs_sha256": sha256(self.runs)}
        publish(self.seals / name, canonical(seal))
        return seal

    def seal_preparation(self, manifest, number, rows, interruption, prefix):
        record = preparation_record(manifest, number, rows, interruption)
        self.event("preparation_end", record)
        name = f"p{number:04d}.json"
        seal = self.seal(name)
        # Verify the fsynced prefix against the live chain before admission.
        exact(document(self.seals / name), seal, "published preparation seal")
        previous = ZERO_HASH
        count = 0
        for count, event in enumerate(records(self.events), 1):
            if prefix < count <= prefix + len(rows):
                exact(event["data"], rows[count - prefix - 1], "published observation")
            exact(event["sequence"], count, "preparation sequence")
            exact(event["previous_sha256"], previous, "preparation predecessor")
            previous = identity(event)
        exact((count, previous), (prefix + len(rows) + 1, self.event_hash), "published preparation")
        return record, seal

    def verify_preparation(self, number, seal):
        exact(document(self.seals / f"p{number:04d}.json"), seal, "bound preparation seal")
        digest = hashlib.sha256()
        for count, event in enumerate(records(self.events), 1):
            digest.update(canonical(event))
            if count == seal["events"]:
                break
        exact(digest.hexdigest(), seal["events_sha256"], "bound preparation prefix")
        exact(sha256(self.runs), seal["runs_sha256"], "bound preparation runs")

    def start(self, attempt, row, started_utc):
        path = self.attempt_path(attempt)
        if not path.parent.exists():
            mkdir(path.parent)
        directory(path.parent)
        mkdir(path)
        metadata = {"schema": RESULTS_SCHEMA, "campaign_id": self.path.name,
                    "attempt": attempt, "scheduled_run": row, "started_utc": started_utc}
        publish(path / "metadata.json", canonical(metadata))
        self.event("attempt_start", {"attempt": attempt, "started_utc": started_utc,
                                     "metadata_sha256": identity(metadata)})
        return path

    def finish(self, attempt, outcome):
        path = self.attempt_path(attempt)
        if self.storage_policy is not None:
            outcome = outcome | {"retained_raw_bytes": self.raw_sizes(path)}
        raw = canonical(outcome)
        require(len(raw) <= MAX_LINE, "outcome exceeds its publication bound")
        publish(path / "outcome.json", raw)
        manifest = checksums(path, ATTEMPT_FILES)
        publish(path / "SHA256SUMS", manifest)
        checksum = hashlib.sha256(manifest).hexdigest()
        ledger = {"attempt": attempt, "status": outcome["status"], "attempt_sha256": checksum}
        if outcome["status"] == "valid":
            run = ledger | {"previous_sha256": self.run_hash}
            append(self.runs, run)
            self.run_count += 1
            self.run_hash = identity(run)
        self.event("attempt_end", ledger)

    @staticmethod
    def raw_sizes(path):
        return {name: regular(path / name).stat().st_size for name in (*STREAMS, "resources.jsonl")}

    def replace(self, group, generation, reason):
        self.event("group_superseded", {"group_id": group, "previous_generation": generation,
                                        "active_generation": generation + 1, "reason": reason})

    def read_frozen(self):
        directory(self.path)
        for name in FROZEN:
            limit = MAX_LINE if name == "configuration.json" else MAX_FROZEN
            require(regular(self.path / name).stat().st_size <= limit, f"{name} exceeds its bound")
        verify_checksums(self.path, FROZEN)
        config = validate(document(self.path / "configuration.json"))
        schedule = document(self.path / "schedule.json", MAX_FROZEN)
        verify(schedule, config)
        exact(schedule, generate(config), "deterministic frozen schedule")
        manifest = document(self.path / "manifest.json", MAX_FROZEN)
        if type(manifest) is dict and "storage_policy" in manifest:
            validate_policy(manifest["storage_policy"])
            extension = " storage_policy"
        else:
            extension = ""
        if type(manifest) is dict and "qualification" in manifest:
            extension += " qualification"
        if type(manifest) is dict and "baseline" in manifest:
            require("qualification" in manifest, "unbound preparation baseline")
            extension += " baseline"
        fields(manifest, "schema driver_schema campaign_id performance_eligible campaign_mode "
               "provenance host" + extension, "manifest")
        exact(manifest["schema"], RESULTS_SCHEMA, "results schema")
        exact(manifest["driver_schema"], DRIVER_SCHEMA, "manifest driver schema")
        exact(manifest["campaign_id"], self.path.name, "campaign directory identity")
        prefix = schedule["plan_id"] + "-"
        require(self.path.name.startswith(prefix) and
                re.fullmatch(r"[0-9a-f]{32}", self.path.name[len(prefix):]), "invalid campaign identity")
        exact(manifest["campaign_mode"], config["campaign_mode"], "campaign mode")
        exact(manifest["performance_eligible"], False, "performance eligibility")
        prov = fields(manifest["provenance"], "source executables build python runtime_environment_sha256 "
                      "configuration_sha256 schedule_sha256 supervisor_schema driver_schema", "provenance")
        fields(prov["source"], "root revision branch upstream_revision ahead behind clean changes "
               "staged_diff_identity_sha256 lockfile_sha256", "source provenance")
        fields(prov["build"], "procedure evidence_kind rustc cargo environment_sha256 target_directory",
               "build provenance")
        for image in fields(prov["executables"], "server driver", "executable provenance").values():
            fields(image, "path sha256 size_bytes device inode", "executable")
            require(type(image["path"]) is str and Path(image["path"]).is_absolute() and
                    type(image["sha256"]) is str and re.fullmatch(r"[0-9a-f]{64}", image["sha256"]),
                    "invalid executable identity")
            for key in ("size_bytes", "device", "inode"):
                integer(image[key], key)
        exact(prov["configuration_sha256"], identity(config), "configuration SHA-256")
        exact(prov["schedule_sha256"], identity(schedule), "schedule SHA-256")
        exact(prov["supervisor_schema"], RESULTS_SCHEMA, "provenance results schema")
        exact(prov["driver_schema"], DRIVER_SCHEMA, "provenance driver schema")
        self.qualification = validate_binding(manifest, config, schedule) if "qualification" in manifest else None
        self.storage_policy = manifest.get("storage_policy")
        return config, schedule, manifest

    def replay(self, schedule, config, observe_attempt=None, observe_boundary=None, observe_baseline=None):
        """Reconstruct active evidence from exact ledgers and immutable artifacts."""
        require(set(item.name for item in self.path.iterdir()) <=
                ({".lock", "SHA256SUMS", "attempts", "seals", "events.jsonl", "runs.jsonl", "SUSPEND"}
                 | set(FROZEN)), "unknown or incomplete campaign artifact")
        manifest = document(self.path / "manifest.json", MAX_FROZEN)
        self.qualification = validate_binding(manifest, config, schedule) if "qualification" in manifest else None
        self.storage_policy = manifest.get("storage_policy")
        if self.storage_policy is not None:
            validate_policy(self.storage_policy)

        def check_boundary(boundary):
            require(type(boundary) is dict, "invalid session boundary")
            if self.storage_policy is not None:
                exact(boundary.get("storage_policy_sha256"), identity(self.storage_policy),
                      "session storage policy identity")
            else:
                require("storage_policy_sha256" not in boundary, "missing frozen storage policy")
            if self.qualification is not None:
                exact(boundary.get("qualification_sha256"), identity(self.qualification), "sealed authorization")
            else:
                require("qualification_sha256" not in boundary, "missing qualification binding")
            if observe_boundary is not None:
                observe_boundary(boundary)

        def verify_seal(name):
            actual = document(directory(self.seals) / name)
            exact(actual, {"events": self.seq, "events_chain_head": self.event_hash,
                           "runs": self.run_count, "runs_chain_head": self.run_hash,
                           "events_sha256": event_digest.hexdigest(),
                           "runs_sha256": run_digest.hexdigest()}, "session checksum seal")
            seals.add(name)
            return identity(actual)

        prepared = "baseline" in manifest
        session_statuses = SESSION_STATUSES | READINESS_STATUSES if prepared else SESSION_STATUSES
        baseline = False
        history = History({row["logical_run_id"]: row for row in schedule["runs"]})
        run_rows = records(self.runs)
        event_digest, run_digest = hashlib.sha256(), hashlib.sha256()
        seals = set()
        self.seq, self.event_hash, self.run_count, self.run_hash = 0, ZERO_HASH, 0, ZERO_HASH
        for event in records(self.events):
            fields(event, "sequence previous_sha256 kind data", "event")
            exact(event["sequence"], self.seq + 1, "event sequence")
            exact(event["previous_sha256"], self.event_hash, "event predecessor")
            self.seq += 1
            self.event_hash = identity(event)
            event_digest.update(canonical(event))
            kind, data = event["kind"], event["data"]
            if kind == "session_start":
                fields(data, "session boundary", kind)
                check_boundary(data["boundary"])
                if prepared:
                    require(any(history.remaining()), "preparation after completion")
                history.start_session(data["session"])
                rows, preparation, guard = [], None, None
                denied = None
                continue
            require(history.open_session, "event outside an active session")
            if prepared and preparation is None:
                if kind == "preparation_sample":
                    require(len(rows) < COUNT, "preparation sample count exceeded")
                    rows.append(data)
                    continue
                require(kind == "preparation_end" and type(data) is dict, "missing preparation")
                preparation = preparation_record(manifest, history.session, rows, data.get("interruption"))
                exact(data, preparation, "sealed preparation")
                seal = verify_seal(f"p{history.session:04d}.json")
                denied = preparation["interruption"] or DENIED.get(preparation["status"])
                history.preparation_results.append(preparation["status"])
                if denied is None:
                    guard = (rows, seal)
                    if not baseline:
                        if observe_baseline:
                            observe_baseline(rows[-1]["observation"])
                        baseline = True
                continue
            if denied:
                require(kind == "session_end" and type(data) is dict and
                        data.get("status") in (denied, "provenance_mismatch"),
                        "session contradicts rejected preparation")
            if kind == "attempt_start":
                self.replay_start(history, data)
            elif kind == "attempt_end":
                run = self.replay_finish(history, data, run_rows, config, observe_attempt, guard)
                guard = None
                if run is not None:
                    run_digest.update(canonical(run))
            elif kind == "group_superseded":
                self.replay_replace(history, data)
            elif kind == "session_end":
                fields(data, "session status reason boundary", kind)
                exact(data["session"], history.session, "session sequence")
                require(history.pending is None and type(data["status"]) is str and
                        data["status"] in session_statuses, "invalid session terminal event")
                if prepared and not denied and data["status"] in READINESS_STATUSES:
                    require(history.failed_in_session and history.last["status"] == data["status"],
                            "readiness rejection without a rejected attempt")
                check_boundary(data["boundary"])
                if data["status"] == "storage_suspended":
                    require(not history.failed_in_session and any(history.remaining()),
                            "storage suspension requires outstanding work and no failed attempt")
                history.final_status = data["status"]
                if history.final_status == "valid":
                    require(not history.failed_in_session and not any(history.remaining()),
                            "completed session has missing or failed runs")
                history.open_session = False
                verify_seal(f"s{history.session:04d}.json")
            else:
                require(False, "unknown journal event type")
        require(next(run_rows, None) is None, "unmatched or duplicate run journal record")
        existing = set()
        for logical in directory(self.attempts).iterdir():
            directory(logical)
            attempts = list(logical.iterdir())
            require(attempts, "empty attempt parent directory")
            for attempt in attempts:
                directory(attempt)
                existing.add((logical.name, attempt.name))
        require(existing == history.seen, "unrecorded or missing attempt directory")
        require({item.name for item in directory(self.seals).iterdir()} == seals,
                "unexpected or incomplete checksum seal")
        require(not history.open_session and history.pending is None,
                "incomplete/unknown outcome; operator must verify ownership and investigate")
        return history

    def replay_start(self, history, data):
        fields(data, "attempt started_utc metadata_sha256", "attempt start")
        require(history.pending is None and not history.failed_in_session,
                "attempt start follows an incomplete or failed attempt in the session")
        attempt = data["attempt"]
        fields(attempt, "logical_run_id group_id attempt_id generation", "attempt identity")
        row = next(history.remaining(), None)
        require(row is not None, "unexpected attempt after completion")
        if history.last and history.last["status"] == "resource_invalid":
            old = history.last["attempt"]
            require(old["generation"] != history.current_generation(old["group_id"]),
                    "resource-invalid group was not superseded")
        exact(attempt, history.attempt(row), "scheduled attempt identity")
        integer(attempt["generation"], "group generation", 1, MAX_EVENTS)
        location = self.attempt_path(attempt)
        metadata = document(directory(location) / "metadata.json")
        exact(metadata, {"schema": RESULTS_SCHEMA, "campaign_id": self.path.name,
                         "attempt": attempt, "scheduled_run": row,
                         "started_utc": data["started_utc"]}, "attempt metadata")
        exact(data["metadata_sha256"], identity(metadata), "attempt metadata hash")
        history.pending = attempt
        logical = attempt["logical_run_id"]
        history.counts[logical] = history.counts.get(logical, 0) + 1
        history.seen.add((logical, attempt["attempt_id"]))

    def replay_finish(self, history, data, run_rows, config, observe_attempt=None, guard=None):
        fields(data, "attempt status attempt_sha256", "attempt end")
        require(history.pending is not None, "terminal event has no corresponding start")
        attempt = history.pending
        exact(data["attempt"], attempt, "terminal attempt identity")
        status = data["status"]
        statuses = STATUSES | READINESS_STATUSES if guard else STATUSES
        require(type(status) is str and status in statuses, "unknown attempt status")
        path = self.attempt_path(attempt)
        require({child.name for child in path.iterdir()} == set(ATTEMPT_FILES) | {"SHA256SUMS"},
                "attempt has missing or unknown artifacts")
        for name in ATTEMPT_FILES:
            limit = {"driver.stdout": REPORT_LIMIT, "resources.jsonl": SAMPLE_BYTES}.get(name, MAX_LINE)
            require(regular(path / name).stat().st_size <= limit, f"oversized artifact {name}")
        exact(data["attempt_sha256"], verify_checksums(path, ATTEMPT_FILES), "terminal checksum")
        extension = " retained_raw_bytes" if self.storage_policy is not None else ""
        if guard:
            extension += " launch"
        outcome = fields(document(path / "outcome.json"), "schema attempt status reason prior_result "
                         "elapsed_ms server_runtime_environment endpoint effective_shards "
                         "observed_server_tokio_workers driver_configuration processes output_truncated "
                         "resource_samples report_summary executable_identity_rechecked ended_utc "
                         "performance_eligible" + extension, "outcome")
        if self.storage_policy is not None:
            exact(outcome["retained_raw_bytes"], self.raw_sizes(path), "retained raw artifact sizes")
        exact(outcome["schema"], RESULTS_SCHEMA, "outcome schema")
        exact(outcome["status"], status, "outcome status")
        exact(outcome["attempt"], attempt, "outcome attempt identity")
        exact(outcome["performance_eligible"], False, "outcome eligibility")
        row = history.rows[attempt["logical_run_id"]]
        exact(outcome["server_runtime_environment"], runtime_settings(row["shards"], config["server_workers"]),
              "server selectors")
        integer(outcome["elapsed_ms"], "attempt elapsed milliseconds")
        integer(outcome["resource_samples"], "resource sample count", 0, SAMPLE_COUNT_LIMIT)
        count = 0
        first = None
        for sample in records(path / "resources.jsonl"):
            if not count:
                first = sample
            if self.qualification is not None:
                evaluator = self.qualification["policy"]["evaluator"]
                validate_thermal(sample.get("thermal"), evaluator != POLICY_V1["evaluator"],
                                 zones=evaluator == POLICY["evaluator"])
                if evaluator == POLICY["evaluator"]:
                    validate_controls(sample.get("controls"), discovery=True)
            count += 1
        exact(count, outcome["resource_samples"], "persisted resource sample count")
        if guard:
            history.guards.append(validate_launch(outcome["launch"], *guard, first, outcome))
        truncated = fields(outcome["output_truncated"], " ".join(STREAMS), "truncation flags")
        require(all(type(flag) is bool for flag in truncated.values()), "invalid truncation flag")
        history.pending = None
        history.last = data
        if status != "valid":
            history.failed_in_session = True
            exact(outcome["report_summary"], None, "failed report summary")
            if observe_attempt is not None:
                observe_attempt(path, row, attempt, outcome, None)
            return None
        report = self.verify_admitted(path, outcome, row, config)
        expected = data | {"previous_sha256": self.run_hash}
        run = next(run_rows, None)
        exact(run, expected, "accepted run record")
        self.run_count += 1
        self.run_hash = identity(run)
        history.accepted.add((attempt["logical_run_id"], attempt["generation"]))
        if history.replacement and all(history.complete(row) for row in history.rows.values()
                                       if row["group_id"] == history.replacement):
            history.replacement = None
        if observe_attempt is not None:
            observe_attempt(path, row, attempt, outcome, report)
        return run

    @staticmethod
    def replay_replace(history, data):
        fields(data, "group_id previous_generation active_generation reason", "group replacement")
        group = allowed_id(data["group_id"])
        require(history.pending is None and not history.failed_in_session,
                "replacement must begin in a new session after cleanup")
        generation = history.can_replace(group)
        exact(data["previous_generation"], generation, "superseded generation")
        exact(data["active_generation"], generation + 1, "replacement generation")
        require(type(data["reason"]) is str and 0 < len(data["reason"]) <= 512,
                "invalid replacement reason")
        history.generation[group] = generation + 1
        history.replacement = group

    @staticmethod
    def verify_admitted(path, outcome, row, config):
        require(not any(outcome["output_truncated"].values()), "accepted stream was truncated")
        exact(outcome["reason"], None, "valid outcome reason")
        exact(outcome["prior_result"], None, "valid outcome prior result")
        exact(outcome["executable_identity_rechecked"], True, "executable identity recheck")
        exact(outcome["effective_shards"], row["shards"], "effective shards")
        exact(outcome["observed_server_tokio_workers"], config["server_workers"], "server worker count")
        require(outcome["resource_samples"] >= 2, "accepted run lacks boundary resource samples")
        endpoint = outcome["endpoint"]
        require(type(endpoint) is str and re.fullmatch(r"127\.0\.0\.1:[1-9][0-9]{0,4}", endpoint)
                and int(endpoint.split(":")[1]) <= 65535, "invalid endpoint in accepted outcome")
        expected = invocation(row, config, endpoint)
        exact(outcome["driver_configuration"], expected, "recorded driver invocation")
        logs = (path / "server.stdout").read_bytes()
        exact(readiness(logs, row["shards"], final=True), endpoint, "persisted readiness address")
        require(b"FerriteKV shutdown complete" in logs, "missing graceful shutdown event")
        processes = fields(outcome["processes"], "server driver", "owned processes")
        for role, process in processes.items():
            fields(process, "pid terminated forced reaped returncode", "process outcome")
            integer(process["pid"], "owned PID", 1)
            exact(process["terminated"], role == "server", "owned process termination")
            exact(process["forced"], False, "owned process force flag")
            exact(process["reaped"], True, "owned process reap flag")
            exact(process["returncode"], 0, "owned process exit")
        record = validate_report((path / "driver.stdout").read_bytes(), 0, expected)
        summary = {name: record[name] for name in ("correctness", "warmup", "cohort")}
        summary["workload_fingerprint"] = record["workload"]["fingerprint"]
        summary["measurement_present"] = record["measurement"] is not None
        exact(outcome["report_summary"], summary, "validated report summary")
        return record
