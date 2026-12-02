#!/usr/bin/env bash
set -euo pipefail

# Build a GPG-signed dnf/yum repository from signed CrossPaste RPM packages.
#
# Usage:
#   RPM_SIGNING_KEY="..." apps/linux/scripts/build-rpm-repo.sh <rpm_dir> <repo_dir>
#
# Verifies every input `crosspaste-*.rpm` against the public key exported from
# RPM_SIGNING_KEY (refusing unsigned or mismatched-key RPMs), copies them into
# <repo_dir>, runs `createrepo_c --no-database`, detach-signs `repomd.xml` as
# `repodata/repomd.xml.asc`, verifies the signature, and publishes
# `RPM-GPG-KEY-CrossPaste` at the repository root.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [[ "$#" -ne 2 ]]; then
    echo "Usage: RPM_SIGNING_KEY=... $0 <rpm_dir> <repo_dir>" >&2
    exit 1
fi

RPM_DIR="$(realpath "$1")"
REPO_DIR="$2"

for tool in gpg rpm createrepo_c; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
        echo "error: required tool not found: ${tool}" >&2
        exit 1
    fi
done

# shellcheck source=apps/linux/scripts/gpg_signing_key.sh
source "${SCRIPT_DIR}/gpg_signing_key.sh"

WORK_DIR="$(mktemp -d)"
GNUPGHOME=""
cleanup() {
    [[ -n "${GNUPGHOME}" && -d "${GNUPGHOME}" ]] && rm -rf "${GNUPGHOME}"
    rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

import_gpg_signing_key RPM_SIGNING_KEY

shopt -s nullglob
RPM_FILES=("${RPM_DIR}"/crosspaste-*.rpm)
if [[ "${#RPM_FILES[@]}" -eq 0 ]]; then
    echo "error: no crosspaste-*.rpm packages found in ${RPM_DIR}" >&2
    exit 1
fi

rm -rf "${REPO_DIR}"
mkdir -p "${REPO_DIR}"

PUBKEY_PATH="${REPO_DIR}/RPM-GPG-KEY-CrossPaste"
gpg --batch --armor --export "${GPG_FINGERPRINT}" > "${PUBKEY_PATH}"
chmod 644 "${PUBKEY_PATH}"

# Verify every RPM against an isolated temporary rpmdb containing only our signing key.
VERIFY_RPMDB="${WORK_DIR}/rpmdb"
mkdir -p "${VERIFY_RPMDB}"
rpm --dbpath "${VERIFY_RPMDB}" --initdb
rpm --dbpath "${VERIFY_RPMDB}" --import "${PUBKEY_PATH}"

for rpm_file in "${RPM_FILES[@]}"; do
    if ! rpm --dbpath "${VERIFY_RPMDB}" -K "${rpm_file}" | grep -F 'digests signatures OK'; then
        echo "error: refusing unsigned or mismatched-key RPM: ${rpm_file}" >&2
        exit 1
    fi
    cp "${rpm_file}" "${REPO_DIR}/"
done

createrepo_c --no-database "${REPO_DIR}"
gpg --batch --armor --detach-sign --digest-algo SHA256 \
    --local-user "${GPG_FINGERPRINT}" \
    --output "${REPO_DIR}/repodata/repomd.xml.asc" \
    "${REPO_DIR}/repodata/repomd.xml"
gpg --batch --verify "${REPO_DIR}/repodata/repomd.xml.asc" "${REPO_DIR}/repodata/repomd.xml"

echo "==> Built signed dnf repository in ${REPO_DIR}:"
ls -la "${REPO_DIR}" "${REPO_DIR}/repodata"
