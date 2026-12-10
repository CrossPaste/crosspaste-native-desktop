#!/usr/bin/env bash
#
# Publish a CrossPaste native Windows x64 MSIX release to the Microsoft Store via msstore-cli (v0.4.4+).
#
# Currently scoped to x64 single-architecture Store packages; multi-architecture
# x64 + ARM64 MSIX Bundle submission is tracked in issue #151.
#
# Ported from Kotlin crosspaste-desktop/scripts/publish-msstore.sh with native repository paths
# (`crates/crosspaste-ui-core/whats-new`) and msstore-cli v0.4.4 positional `publish` syntax.
#
# Usage:
#   apps/windows/scripts/publish-msstore.sh <full-version> [--msix <path>] [--product-id <id>] [--dry-run]
#     <full-version>   e.g. 3.0.0.1 (the release tag / OSS prefix; base version is x.y.z)
#     --msix <path>    use a local Store x64 MSIX (manifest Version x.y.z.0) instead of downloading from OSS
#     --product-id     Store product ID; defaults to $WINDOWS_STORE_ID
#     --dry-run        stop before any msstore call that mutates the submission

set -euo pipefail

OSS_BASE="${CROSSPASTE_OSS_BASE:-https://oss.crosspaste.com}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
WHATS_NEW_DIR="$REPO_ROOT/crates/crosspaste-ui-core/whats-new"
RELEASE_NOTES_MAX=1490

VERSION="${1:-}"
[[ -n "$VERSION" && "$VERSION" != --* ]] || {
  echo "Usage: $0 <full-version> [--msix <path>] [--product-id <id>] [--dry-run]" >&2
  exit 2
}
shift

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
  echo "Invalid version '$VERSION': expected N.N.N.N (e.g. 3.0.0.1)." >&2
  exit 2
}

MSIX=""
ARCH="x64"
PRODUCT_ID="${WINDOWS_STORE_ID:-}"
DRY_RUN=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --msix) [[ $# -ge 2 ]] || { echo "Missing value for --msix." >&2; exit 2; }; MSIX="$2"; shift 2 ;;
    --arch)
      [[ $# -ge 2 ]] || { echo "Missing value for --arch." >&2; exit 2; }
      ARCH="$2"
      shift 2
      ;;
    --product-id) [[ $# -ge 2 ]] || { echo "Missing value for --product-id." >&2; exit 2; }; PRODUCT_ID="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done

[[ "$ARCH" == "x64" ]] || {
  echo "Unsupported Store architecture '$ARCH': Microsoft Store submissions are currently x64-only (multi-arch MSIX bundle tracked in issue #151)." >&2
  exit 2
}
[[ -n "$PRODUCT_ID" ]] || { echo "Missing Store product ID: set WINDOWS_STORE_ID or pass --product-id." >&2; exit 2; }
[[ "$DRY_RUN" == 1 ]] || command -v msstore >/dev/null || { echo "msstore-cli not found on PATH." >&2; exit 2; }
command -v jq >/dev/null || { echo "jq not found on PATH." >&2; exit 2; }

if command -v sha256sum >/dev/null; then
  SHA256="sha256sum"
else
  SHA256="shasum -a 256"
fi

BASE_VERSION="${VERSION%.*}"
MSIX_NAME="crosspaste-${BASE_VERSION}-store.x64.msix"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

if [[ -z "$MSIX" ]]; then
  echo "Downloading $MSIX_NAME from $OSS_BASE/$VERSION/ ..."
  curl -fsS -o "$WORK_DIR/$MSIX_NAME" "$OSS_BASE/$VERSION/$MSIX_NAME"
  curl -fsS -o "$WORK_DIR/checksum.txt" "$OSS_BASE/$VERSION/checksum.txt"
  EXPECTED="$(awk -v f="$MSIX_NAME" '{sub(/^\*/, "", $2)} $2 == f {print $1}' "$WORK_DIR/checksum.txt")"
  [[ -n "$EXPECTED" ]] || { echo "$MSIX_NAME not found in checksum.txt." >&2; exit 1; }
  ACTUAL="$($SHA256 "$WORK_DIR/$MSIX_NAME" | awk '{print $1}')"
  [[ "$ACTUAL" == "$EXPECTED" ]] || { echo "SHA256 mismatch for $MSIX_NAME: expected $EXPECTED, got $ACTUAL." >&2; exit 1; }
  echo "SHA256 verified: $ACTUAL"
  MSIX="$WORK_DIR/$MSIX_NAME"
else
  [[ -f "$MSIX" ]] || { echo "MSIX not found: $MSIX" >&2; exit 1; }
fi

read_msix_manifest() {
  local archive="$1"
  if command -v unzip >/dev/null 2>&1; then
    unzip -p "$archive" AppxManifest.xml
    return $?
  fi
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import sys, zipfile; print(zipfile.ZipFile(sys.argv[1]).read("AppxManifest.xml").decode("utf-8"))' "$archive"
    return $?
  fi
  if command -v powershell.exe >/dev/null 2>&1; then
    local win_archive="$archive"
    if command -v cygpath >/dev/null 2>&1; then
      win_archive="$(cygpath -w "$archive")"
    fi
    CROSSPASTE_MSIX_PATH="$win_archive" powershell.exe -NoProfile -NonInteractive -Command '
      $ErrorActionPreference = "Stop"
      Add-Type -AssemblyName System.IO.Compression.FileSystem
      $z = [System.IO.Compression.ZipFile]::OpenRead($env:CROSSPASTE_MSIX_PATH)
      try {
        $entry = $z.GetEntry("AppxManifest.xml")
        if ($null -eq $entry) { throw "AppxManifest.xml not found in MSIX" }
        $r = New-Object System.IO.StreamReader($entry.Open(), [System.Text.Encoding]::UTF8)
        try { $r.ReadToEnd() } finally { $r.Dispose() }
      } finally { $z.Dispose() }
    '
    return $?
  fi
  echo "Cannot verify AppxManifest.xml inside $archive: none of unzip, python3, or powershell.exe is available on PATH." >&2
  return 1
}

MANIFEST_XML="$(read_msix_manifest "$MSIX")"
IDENTITY_TAG="$(printf '%s' "$MANIFEST_XML" | tr '\r\n\t' '   ' | grep -o '<Identity [^>]*>')"
[[ -n "$IDENTITY_TAG" ]] || {
  echo "Failed to locate <Identity ...> in AppxManifest.xml of $MSIX." >&2
  exit 1
}
MANIFEST_VERSION="$(printf '%s' "$IDENTITY_TAG" | grep -o ' Version="[^"]*"' | cut -d'"' -f2)"
MANIFEST_ARCH="$(printf '%s' "$IDENTITY_TAG" | grep -o ' ProcessorArchitecture="[^"]*"' | cut -d'"' -f2)"
[[ "$MANIFEST_VERSION" == "$BASE_VERSION.0" ]] || {
  echo "Manifest Version of $MSIX is '$MANIFEST_VERSION', expected '$BASE_VERSION.0' (Store packages must use revision 0)." >&2
  exit 1
}
[[ "$MANIFEST_ARCH" == "x64" ]] || {
  echo "Manifest ProcessorArchitecture of $MSIX is '$MANIFEST_ARCH', expected 'x64' (multi-arch MSIX bundle tracked in issue #151)." >&2
  exit 1
}
echo "Manifest verified: Version=$MANIFEST_VERSION, ProcessorArchitecture=$MANIFEST_ARCH"

release_notes() {
  local file="$1"
  awk -v max="$RELEASE_NOTES_MAX" -v ver="$BASE_VERSION" '
    function flush() {
      if (buf == "" || done) { buf = ""; return }
      candidate = out (out == "" ? "" : "\n\n") buf
      if (length(candidate) <= max) out = candidate; else done = 1
      buf = ""
    }
    /^# \[/ { if (started) exit; if (index($0, "# [" ver "]") == 1) started = 1; next }
    !started { next }
    /^## /  { flush(); sub(/^## /, ""); buf = "• " $0; next }
    NF      { buf = buf (buf == "" ? "" : "\n") $0 }
    END     { flush(); print out }
  ' "$file"
}

NOTES_EN="$(release_notes "$WHATS_NEW_DIR/en.md")"
NOTES_ZH="$(release_notes "$WHATS_NEW_DIR/zh.md")"
[[ -n "$NOTES_EN" ]] || { echo "No '# [$BASE_VERSION]' section found in $WHATS_NEW_DIR/en.md." >&2; exit 1; }
[[ -n "$NOTES_ZH" ]] || echo "WARNING: no '# [$BASE_VERSION]' section in $WHATS_NEW_DIR/zh.md — zh-cn release notes will not be updated." >&2
echo "--- en-us release notes (${#NOTES_EN} chars) ---"
echo "$NOTES_EN"
echo "--- zh-cn release notes ---"
echo "$NOTES_ZH"
echo "-----------------------------------------------"

if [[ "$DRY_RUN" == 1 ]]; then
  echo "Dry run: would upload $MSIX to product $PRODUCT_ID via 'msstore publish \"$MSIX\" --appId \"$PRODUCT_ID\" --noCommit', then patch release notes, publish, poll."
  exit 0
fi

echo "Uploading package into a fresh pending submission ..."
msstore publish "$MSIX" --appId "$PRODUCT_ID" --noCommit

echo "Fetching the pending submission ..."
SUBMISSION_JSON="$(msstore submission get "$PRODUCT_ID" | tr -d '\r' | sed -e $'s/\x1b\\[[0-9;]*m//g' | awk '/^\{/{found=1} found')"
jq -e . >/dev/null <<<"$SUBMISSION_JSON" || { echo "Could not parse submission JSON from 'msstore submission get'." >&2; exit 1; }

jq -e '.Status and .Status != "Published"' >/dev/null <<<"$SUBMISSION_JSON" || {
  echo "Fetched submission is not a pending draft (Status=$(jq -r .Status <<<"$SUBMISSION_JSON")); aborting before touching metadata." >&2
  exit 1
}

jq -e '.Listings["en-us"].BaseListing' >/dev/null <<<"$SUBMISSION_JSON" || {
  echo "Submission has no en-us listing (or the JSON shape changed); refusing to guess." >&2
  exit 1
}

PATCHED_JSON="$(jq -c --arg en "$NOTES_EN" --arg zh "$NOTES_ZH" '
  .Listings["en-us"].BaseListing.ReleaseNotes = $en
  | if .Listings["zh-cn"] and ($zh != "") then .Listings["zh-cn"].BaseListing.ReleaseNotes = $zh else . end
' <<<"$SUBMISSION_JSON")"

jq -e --arg en "$NOTES_EN" '.Listings["en-us"].BaseListing.ReleaseNotes == $en' >/dev/null <<<"$PATCHED_JSON" || {
  echo "Release-notes patch did not take effect; aborting." >&2
  exit 1
}

if [[ -n "$NOTES_ZH" ]] && ! jq -e '.Listings["zh-cn"]' >/dev/null <<<"$SUBMISSION_JSON"; then
  echo "WARNING: no zh-cn listing in the submission — Chinese release notes will NOT be published." >&2
fi

echo "Updating submission metadata (release notes) ..."
msstore submission updateMetadata "$PRODUCT_ID" "$PATCHED_JSON"

echo "Committing the submission ..."
msstore submission publish "$PRODUCT_ID"

echo "Polling submission status until the Store finishes processing ..."
msstore submission poll "$PRODUCT_ID"
