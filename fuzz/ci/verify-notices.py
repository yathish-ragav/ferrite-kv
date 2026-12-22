"""Verify frozen registry archives and reproduce qualified license evidence."""
import hashlib
import os
from pathlib import Path
import tarfile
import tomllib

stage = Path(os.environ["M7C_STAGE"])
evidence = stage / "evidence"
repo = Path(os.environ["GITHUB_WORKSPACE"])
cache = Path(os.environ["CARGO_HOME"]) / "registry/cache"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


packages = {}
for lock in (repo / "fuzz/ci/cargo-fuzz.lock", repo / "fuzz/Cargo.lock"):
    for package in tomllib.loads(lock.read_text())["package"]:
        if package.get("source"):
            require(package["source"] == "registry+https://github.com/rust-lang/crates.io-index",
                    "unexpected registry source")
            key = f'{package["name"]}-{package["version"]}'
            require(packages.setdefault(key, package["checksum"]) == package["checksum"],
                    f"conflicting archive checksums for {key}")
packages["cargo-fuzz-0.13.2"] = "5acfd01930e49823e58c30dd8012d3338a620377d7c7d4cc140ca4b2169400e2"
archive_rows = []
for key, checksum in sorted(packages.items()):
    archives = ([stage / "cargo-fuzz.crate"] if key == "cargo-fuzz-0.13.2"
                else list(cache.glob(f"*/{key}.crate")))
    require(len(archives) == 1, f"missing or ambiguous archive: {key}")
    archive = archives[0]
    with archive.open("rb") as source:
        require(hashlib.file_digest(source, "sha256").hexdigest() == checksum, f"archive mismatch: {key}")
    archive_rows.append(f"{checksum}  {key}.crate\n")
    with tarfile.open(archive, "r:gz") as crate:
        manifest = tomllib.loads(crate.extractfile(f"{key}/Cargo.toml").read().decode())["package"]
        license_file = manifest.get("license-file")
        for member in crate:
            path = Path(member.name)
            declared = license_file and str(Path(*path.parts[1:])) == license_file
            notice = path.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE", "AUTHORS"))
            if not member.isfile() or not (declared or notice):
                continue
            require(not path.is_absolute() and ".." not in path.parts and member.size <= 1048576,
                    f"unexpected notice in {key}")
            target = evidence / "notices" / key / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(crate.extractfile(member).read())
        if key == "libfuzzer-sys-0.4.13":
            # The archive supplies wrapper licenses, but the vendored LLVM
            # notices are embedded in the C++ headers and crate README.
            attribution = evidence / "llvm-attribution"
            attribution.mkdir()
            readme = crate.extractfile(f"{key}/README.md").read()
            require(b"licensed NCSA" in readme, "missing declared NCSA attribution")
            (attribution / "libfuzzer-sys-README.md").write_bytes(readme)
            (attribution / "libfuzzer-README.txt").write_bytes(
                crate.extractfile(f"{key}/libfuzzer/README.txt").read())
            headers = []
            for member in crate.getmembers():
                path = Path(member.name)
                if not member.isfile() or path.suffix not in (".cpp", ".h", ".def"):
                    continue
                require(path.parts[:2] == (key, "libfuzzer"), "unexpected C++ source path")
                data = crate.extractfile(member).read()
                lines = data.splitlines(keepends=True)
                header = b"".join(lines[:15])
                require(b"Apache-2.0 WITH LLVM-exception" in header, f"missing LLVM header: {path}")
                headers.append(str(path).encode() + b"\n" + header + b"\n")
            require(headers, "no LLVM source headers found")
            (attribution / "source-headers.txt").write_bytes(b"".join(headers))

actual = {}
for path in (evidence / "notices").rglob("*"):
    if path.is_file():
        actual["./" + str(path.relative_to(evidence))] = hashlib.sha256(path.read_bytes()).hexdigest()
expected = dict((path, digest) for digest, path in
                (line.split("  ", 1) for line in (repo / "fuzz/ci/approved-notices.sha256").read_text().splitlines()))
require(actual == expected, "packaged notices differ from the qualification artifact")
(evidence / "archives.sha256").write_text("".join(archive_rows))
