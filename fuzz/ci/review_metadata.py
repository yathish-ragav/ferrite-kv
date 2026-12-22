"""Collect registry integrity, license and advisory evidence without builds."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import tarfile
import tomllib

stage = Path(os.environ["M7C_STAGE"])
evidence = stage / "evidence"
cache = Path(os.environ["CARGO_HOME"]) / "registry/cache"
database = stage / "advisory-db/crates"
patched = {
    "anyhow": "1.0.103",
    "crossbeam-epoch": "0.9.20",
    "rustix": "1.1.6",
    "serde_json": "1.0.157",
}


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


for graph in ("cli", "harness"):
    lock = tomllib.loads((evidence / f"{graph}-candidate.lock").read_text())
    packages = json.loads((evidence / f"{graph}-all.json").read_text())["packages"]
    metadata = {(p["name"], p["version"]): p for p in packages}
    if graph == "cli":
        for name, version in patched.items():
            require([p["version"] for p in lock["package"] if p["name"] == name] == [version],
                    f"candidate does not pin {name} to {version}")
    rows = []
    for package in lock["package"]:
        name, version = package["name"], package["version"]
        if name == "ferrite-kv-fuzz" and graph == "harness":
            continue
        meta = metadata[(name, version)]
        if name == "cargo-fuzz" and graph == "cli" and "source" not in package:
            archive = stage / "cargo-fuzz.crate"
            checksum = "5acfd01930e49823e58c30dd8012d3338a620377d7c7d4cc140ca4b2169400e2"
        else:
            require(package.get("source") == "registry+https://github.com/rust-lang/crates.io-index",
                    f"unexpected registry source for {name}")
            matches = list(cache.glob(f"*/{name}-{version}.crate"))
            require(len(matches) == 1, f"missing or ambiguous archive for {name}-{version}")
            archive, checksum = matches[0], package["checksum"]
        require(digest(archive) == checksum, f"archive checksum mismatch for {name}-{version}")
        require(meta["license"] or meta["license_file"], f"missing declared license for {name}")
        notice_dir = evidence / "notices" / f"{name}-{version}"
        notice_dir.mkdir(parents=True, exist_ok=True)
        with tarfile.open(archive, "r:gz") as crate:
            for member in crate:
                path = Path(member.name)
                license_file = meta["license_file"]
                declared = license_file and str(Path(*path.parts[1:])) == license_file
                notice = path.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE", "AUTHORS"))
                if not member.isfile() or not (declared or notice):
                    continue
                require(not path.is_absolute() and ".." not in path.parts and member.size <= 1048576,
                        f"unexpected notice entry in {archive.name}")
                target = notice_dir / path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(crate.extractfile(member).read())
        advisories = sorted((database / name).glob("RUSTSEC-*.md"))
        advisory_dir = evidence / "advisories" / name
        advisory_dir.mkdir(parents=True, exist_ok=True)
        for advisory in advisories:
            shutil.copyfile(advisory, advisory_dir / advisory.name)
        rows.append({"name": name, "version": version, "checksum": checksum,
                     "license": meta["license"], "license_file": meta["license_file"],
                     "rust_version": meta["rust_version"],
                     "advisories_to_review": [p.stem for p in advisories]})
    (evidence / f"{graph}-review.json").write_text(json.dumps(rows, indent=2) + "\n")
