#!/usr/bin/env bash
# Locked build only, after approval on the disposable runner.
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
grep -Fx 'commit-hash: beae781308e9ddef13074a03faf57ca2fac59a5b' "$evidence/rustc.txt"
cp "$GITHUB_WORKSPACE/fuzz/ci/cargo-fuzz.lock" "$cli/Cargo.lock"
cp "$cli/Cargo.lock" "$evidence/cli-frozen.lock"
cp "$GITHUB_WORKSPACE/fuzz/Cargo.lock" "$evidence/harness-frozen.lock"
for manifest in "$cli/Cargo.toml" "$GITHUB_WORKSPACE/fuzz/Cargo.toml"; do
    rustup run "$TOOLCHAIN" cargo fetch --locked --manifest-path "$manifest"
done
python3 "$GITHUB_WORKSPACE/fuzz/ci/verify-notices.py"
# The crate omits LLVM's central license file. Preserve the reviewed upstream
# reference (including the legacy NCSA text) alongside its own notices.
printf '%s\n' 'https://github.com/llvm/llvm-project/blob/llvmorg-22.1.6/LICENSE.TXT' \
    'Upstream SHA-256: 8d85c1057d742e597985c7d4e6320b015a9139385cff4cbae06ffc0ebe89afee' \
    'Repository copy: extra blank line at EOF removed.' > "$evidence/llvm-attribution/license-source.txt"
cp "$GITHUB_WORKSPACE/fuzz/ci/LLVM-LICENSE.txt" "$evidence/llvm-attribution/LLVM-LICENSE.txt"
printf '%s  %s\n' 3340babe8ac7bc6ae294d93aa01c310a250d43d5b760e5c12954882d4e5c83c7 "$evidence/llvm-attribution/LLVM-LICENSE.txt" | sha256sum -c
grep -F 'LLVM Exceptions to the Apache 2.0 License' "$evidence/llvm-attribution/LLVM-LICENSE.txt"
grep -Fx 'University of Illinois/NCSA' "$evidence/llvm-attribution/LLVM-LICENSE.txt"
grep -Fx 'Open Source License' "$evidence/llvm-attribution/LLVM-LICENSE.txt"

export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 CXX=/usr/bin/g++-13 CC=/usr/bin/gcc-13
export CC_ENABLE_DEBUG_OUTPUT=1
# Use the exact toolchain executables and no inherited compiler overrides.
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER CFLAGS CXXFLAGS
/usr/bin/gcc-13 --version > "$evidence/cc.txt"
/usr/bin/g++-13 --version > "$evidence/cxx.txt"
sysroot=$(rustup run "$TOOLCHAIN" rustc --print sysroot)
export RUSTC="$sysroot/bin/rustc" M7C_REAL_CARGO="$sysroot/bin/cargo"
export CARGO_TARGET_DIR="$M7C_STAGE/cli-target"
"$M7C_REAL_CARGO" install --path "$cli" --locked --offline --root "$M7C_STAGE/install" -vv \
    > "$evidence/cli-build.log" 2>&1
cmp "$cli/Cargo.lock" "$evidence/cli-frozen.lock"
cli_binary="$M7C_STAGE/install/bin/cargo-fuzz"
"$cli_binary" --version | tee "$evidence/cargo-fuzz-version.txt"
grep -Fx 'cargo-fuzz 0.13.2' "$evidence/cargo-fuzz-version.txt"
sha256sum "$cli_binary" > "$evidence/executables.sha256"
"$cli_binary" fuzz build --help > "$evidence/cargo-fuzz-build-help.txt"

# cargo-fuzz delegates compilation to Cargo. Enforce locked/offline on the
# actual child invocation even if the CLI has no equivalent build flags.
mkdir "$M7C_STAGE/wrappers"
cat > "$M7C_STAGE/wrappers/cargo" <<'EOF'
#!/bin/bash
set -euo pipefail
case "$1" in
    build)
        printf '%q ' "$M7C_REAL_CARGO" "$@" --locked --offline -vv >> "$M7C_CARGO_COMMANDS"
        printf '\n' >> "$M7C_CARGO_COMMANDS"
        exec "$M7C_REAL_CARGO" "$@" --locked --offline -vv
        ;;
    --version|-V) exec "$M7C_REAL_CARGO" "$@" ;;
    *) exit 1 ;;
esac
EOF
cat > "$M7C_STAGE/wrappers/linker" <<'EOF'
#!/bin/bash
set -euo pipefail
printf '%q ' /usr/bin/gcc-13 "$@" >> "$M7C_LINK_COMMANDS"
printf '\n' >> "$M7C_LINK_COMMANDS"
exec /usr/bin/gcc-13 "$@"
EOF
chmod 700 "$M7C_STAGE/wrappers/"*
export PATH="$M7C_STAGE/wrappers:$sysroot/bin:$PATH"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$M7C_STAGE/wrappers/linker"
export CARGO_TARGET_DIR="$M7C_STAGE/harness-target"
for target in decoder_streaming structured_encoder; do
    export M7C_CARGO_COMMANDS="$evidence/$target-cargo-command.txt"
    export M7C_LINK_COMMANDS="$evidence/$target-link-command.txt"
    "$cli_binary" fuzz build --sanitizer address --target x86_64-unknown-linux-gnu \
        --target-dir "$CARGO_TARGET_DIR" --fuzz-dir "$GITHUB_WORKSPACE/fuzz" "$target" \
        > "$evidence/$target-build.log" 2>&1
    test -s "$M7C_CARGO_COMMANDS"
    test -s "$M7C_LINK_COMMANDS"
    grep -E -- '-[CZ]sanitizer=address' "$evidence/$target-build.log" > /dev/null
    grep -F -- '-sanitizer-coverage-inline-8bit-counters' "$evidence/$target-build.log" > /dev/null
    binary="$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/$target"
    test -x "$binary"
    file "$binary" > "$evidence/$target-elf.txt"
    readelf -SW "$binary" > "$evidence/$target-sections.txt"
    nm --defined-only "$binary" > "$M7C_STAGE/$target-symbols.txt"
    grep -E ' (__asan_init|__sanitizer_cov_8bit_counters_init|LLVMFuzzerTestOneInput)$' \
        "$M7C_STAGE/$target-symbols.txt" > "$evidence/$target-instrumentation.txt"
    for symbol in __asan_init __sanitizer_cov_8bit_counters_init LLVMFuzzerTestOneInput; do
        grep -E " $symbol\$" "$evidence/$target-instrumentation.txt"
    done
    grep -F '__sancov_cntrs' "$evidence/$target-sections.txt"
    sha256sum "$binary" >> "$evidence/executables.sha256"
    cmp "$GITHUB_WORKSPACE/fuzz/Cargo.lock" "$evidence/harness-frozen.lock"
done
