#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${MACOS_DIR}/../.." && pwd)"

PROFILE="${1:-debug}"
if [[ "${PROFILE}" != "debug" && "${PROFILE}" != "release" ]]; then
    echo "Usage: $0 [debug|release]" >&2
    exit 1
fi

CARGO_FLAGS=()
if [[ "${PROFILE}" == "release" ]]; then
    CARGO_FLAGS+=(--release)
fi

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"

echo "==> Building crosspaste-ffi (${PROFILE}, MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
cargo build --manifest-path "${REPO_ROOT}/Cargo.toml" -p crosspaste-ffi ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}

STATIC_LIB="${REPO_ROOT}/target/${PROFILE}/libcrosspaste_ffi.a"
if [[ ! -f "${STATIC_LIB}" ]]; then
    echo "error: expected static library at ${STATIC_LIB}" >&2
    exit 1
fi

TMP_OUT="${REPO_ROOT}/target/uniffi-swift"
rm -rf "${TMP_OUT}"
mkdir -p "${TMP_OUT}"

echo "==> Generating UniFFI Swift bindings..."
cargo run --manifest-path "${REPO_ROOT}/Cargo.toml" \
    -p crosspaste-ffi --features bindgen-cli --bin uniffi-bindgen -- \
    generate --library "${STATIC_LIB}" \
    --language swift \
    --out-dir "${TMP_OUT}"

GEN_DIR="${MACOS_DIR}/Generated"
rm -rf "${GEN_DIR}"
mkdir -p \
    "${GEN_DIR}/CCrossPasteFFI/include" \
    "${GEN_DIR}/CrossPasteFFI" \
    "${GEN_DIR}/lib"

cp "${TMP_OUT}/crosspaste_ffiFFI.h" "${GEN_DIR}/CCrossPasteFFI/include/crosspaste_ffiFFI.h"
cp "${TMP_OUT}/crosspaste_ffiFFI.modulemap" "${GEN_DIR}/CCrossPasteFFI/include/module.modulemap"
cp "${TMP_OUT}/crosspaste_ffi.swift" "${GEN_DIR}/CrossPasteFFI/crosspaste_ffi.swift"
# Provide an empty C translation unit so SwiftPM compiles CCrossPasteFFI as a valid C target.
cat > "${GEN_DIR}/CCrossPasteFFI/shim.c" <<'EOF'
// Empty translation unit for SwiftPM C target CCrossPasteFFI.
EOF
ln -sf "${STATIC_LIB}" "${GEN_DIR}/lib/libcrosspaste_ffi.a"

echo "==> Generated Swift bindings and linked ${STATIC_LIB}"
