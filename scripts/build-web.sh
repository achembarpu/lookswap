#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${WASI_SDK_PATH:?Set WASI_SDK_PATH to an extracted WASI SDK 30.0 directory}"
export CC_wasm32_wasip1="$WASI_SDK_PATH/bin/clang"
export AR_wasm32_wasip1="$WASI_SDK_PATH/bin/llvm-ar"
export CFLAGS_wasm32_wasip1="-DCMS_NO_PTHREADS"
export CARGO_TARGET_DIR="$PWD/target"
# Use the rustup compiler associated with the installed WASI target.
RUSTC="$(rustup which rustc)"
export RUSTC
preset_cargo="$(rustup which cargo)"
"$preset_cargo" build --locked --target wasm32-wasip1 --lib --release
out=target/pages/lookswap
mkdir -p "$out"
cp web/index.html web/style.css web/app.js web/worker.js web/favicon.svg "$out/"
cp "$CARGO_TARGET_DIR/wasm32-wasip1/release/lookswap.wasm" "$out/converter.wasm"
python3 scripts/web-notices.py "$preset_cargo" "$out/third-party-notices.txt"
cp "$("$RUSTC" --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$out/rust-library-notices.html"
cp LICENSE "$out/LICENSE.txt"
touch "$out/.nojekyll"
echo "Built $out/"
