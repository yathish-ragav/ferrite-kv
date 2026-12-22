#!/usr/bin/env bash
# Metadata only, after approval on the disposable runner.
set -euo pipefail
umask 077
: "${M7C_STAGE:?}" "${TOOLCHAIN:?}" "${CARGO_HOME:?}" "${RUSTUP_HOME:?}"
test "$RUNNER_ENVIRONMENT" = github-hosted
evidence="$M7C_STAGE/evidence"
cli="$M7C_STAGE/cargo-fuzz-0.13.2"
fetch() {
    curl --fail --silent --show-error --location --proto '=https' \
        --max-time 120 --max-filesize 20971520 "$1" -o "$2"
}
fetch https://static.rust-lang.org/dist/2026-06-10/channel-rust-nightly.toml "$evidence/nightly.toml"
printf '%s  %s\n' 62894133face6c10c32614e86b43483e010652dcd5d543f51a5e7ec1c6a68fa8 "$evidence/nightly.toml" | sha256sum -c
rustup toolchain install "$TOOLCHAIN" --profile minimal --component rust-src --component llvm-tools-preview
rustup run "$TOOLCHAIN" rustc -Vv > "$evidence/rustc.txt"
rustup run "$TOOLCHAIN" cargo -Vv > "$evidence/cargo.txt"
grep -F '1.98.0-nightly (beae78130 2026-06-09)' "$evidence/rustc.txt"
grep -Fx 'cargo 1.98.0-nightly (0b1123a48 2026-06-01)' "$evidence/cargo.txt"
grep -Fx 'commit-hash: 0b1123a48825309b697312b44fdb64b3df00c958' "$evidence/cargo.txt"
rustup component list --toolchain "$TOOLCHAIN" --installed > "$evidence/components.txt"
fetch https://static.crates.io/crates/cargo-fuzz/cargo-fuzz-0.13.2.crate "$M7C_STAGE/cargo-fuzz.crate"
printf '%s  %s\n' 5acfd01930e49823e58c30dd8012d3338a620377d7c7d4cc140ca4b2169400e2 "$M7C_STAGE/cargo-fuzz.crate" | sha256sum -c
tar -xzf "$M7C_STAGE/cargo-fuzz.crate" -C "$M7C_STAGE"
printf '%s  %s\n' f64e1eceaceb7be6365539911f45d73bfe7b3afc8370281cca943a8a28b395b3 "$cli/Cargo.lock" | sha256sum -c
cp "$cli/Cargo.lock" "$evidence/cli-published.lock"
# These are the minimum patched versions from the historical advisory ledger.
# Abort on incompatible constraints or unavailable versions.
for change in 'anyhow@1.0.102 1.0.103' 'crossbeam-epoch@0.9.18 0.9.20' 'rustix@1.1.4 1.1.6' 'serde_json@1.0.150 1.0.157'; do
    read -r package version <<< "$change"
    rustup run "$TOOLCHAIN" cargo update --manifest-path "$cli/Cargo.toml" -p "$package" --precise "$version"
done
for graph in cli harness; do
    manifest="$cli/Cargo.toml"
    if [[ "$graph" = harness ]]; then manifest="$GITHUB_WORKSPACE/fuzz/Cargo.toml"; fi
    rustup run "$TOOLCHAIN" cargo fetch --manifest-path "$manifest" --locked
    rustup run "$TOOLCHAIN" cargo metadata --manifest-path "$manifest" --locked --format-version 1 > "$evidence/$graph-all.json"
    rustup run "$TOOLCHAIN" cargo metadata --manifest-path "$manifest" --locked --format-version 1 --filter-platform x86_64-unknown-linux-gnu > "$evidence/$graph-linux.json"
    cp "$(dirname "$manifest")/Cargo.lock" "$evidence/$graph-candidate.lock"
done
# Review the current complete database against both locks at the approval gate.
git clone --depth 1 https://github.com/RustSec/advisory-db.git "$M7C_STAGE/advisory-db"
git -C "$M7C_STAGE/advisory-db" rev-parse HEAD > "$evidence/rustsec-commit.txt"
python3 "$GITHUB_WORKSPACE/fuzz/ci/review_metadata.py"
(cd "$evidence" && sha256sum ./*.lock ./*.json > graph.sha256)
