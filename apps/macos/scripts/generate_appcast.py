#!/usr/bin/env python3
"""Generate, sign, and verify Sparkle 2 macOS appcast feeds and release metadata.

Uses zero-dependency RFC 8032 PureEdDSA (Ed25519) signing and verification via
OpenSSL (with automatic fallback to Python `cryptography` when available) so CI
runners and developer machines on macOS, Linux, and Windows can generate and
audit `appcast-macos.xml`, optional legacy Conveyor `appcast-{aarch64,amd64}.rss`
migration feeds, `metadata.properties`, `desktop.json`, and `checksum.txt`.

Key formats accepted:
  - Raw 32-byte Ed25519 public key encoded as Base64 (44 chars; Sparkle `SUPublicEDKey`)
  - Raw 32-byte Ed25519 seed private key encoded as Base64 (Sparkle 2 `generate_keys` format)
  - 64-byte expanded Ed25519 private key (seed || public) encoded as Base64
  - PKCS#8 PEM Ed25519 private key file
"""

from __future__ import annotations

import argparse
import base64
import datetime
import email.utils
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from pathlib import Path

SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
ALLOWED_ARCHIVE_EXTS = (".zip", ".dmg", ".tar.xz")
ARCH_ORDER = {"universal": 0, "arm64": 1, "x86_64": 2}
ARCH_PATTERNS = {
    "universal": ("universal", "fat"),
    "arm64": ("arm64", "aarch64"),
    "x86_64": ("x86_64", "amd64", "x64", "intel"),
}

# RFC 8410 DER prefixes for raw 32-byte Ed25519 keys.
ED25519_PKCS8_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
ED25519_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")

SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.-]+)?$")
QUAD_VERSION_RE = re.compile(r"^\d+\.\d+\.\d+\.\d+$")
MIN_OS_RE = re.compile(r"^\d+\.\d+(?:\.\d+)?$")


@dataclass(frozen=True)
class ArchiveArtifact:
    path: Path
    arch: str
    url: str
    signature: str
    length: int
    sha256: str


def _der_to_pem(der: bytes, label: str) -> bytes:
    b64 = base64.encodebytes(der).decode("ascii")
    return f"-----BEGIN {label}-----\n{b64}-----END {label}-----\n".encode("ascii")


def _pem_to_der(pem: bytes) -> bytes:
    lines = [
        line.strip()
        for line in pem.decode("ascii").splitlines()
        if line.strip() and not line.strip().startswith("-----")
    ]
    return base64.b64decode("".join(lines))


def _resolve_openssl() -> str:
    exe = shutil.which("openssl")
    if exe:
        return exe
    for candidate in (
        "/opt/homebrew/bin/openssl",
        "/usr/local/bin/openssl",
        "/usr/bin/openssl",
    ):
        if Path(candidate).is_file():
            return candidate
    raise RuntimeError(
        "openssl executable not found on PATH (and Python `cryptography` is not installed)."
    )


def _try_import_cryptography():
    try:
        from cryptography.hazmat.primitives import serialization
        from cryptography.hazmat.primitives.asymmetric.ed25519 import (
            Ed25519PrivateKey,
            Ed25519PublicKey,
        )

        return Ed25519PrivateKey, Ed25519PublicKey, serialization
    except Exception:
        return None


def _run_openssl(args: list[str], *, check: bool = True) -> subprocess.CompletedProcess[bytes]:
    openssl = _resolve_openssl()
    return subprocess.run(
        [openssl, *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=check,
    )


def parse_private_key_seed(raw_text_or_path: str) -> bytes:
    """Parse an Ed25519 private key from file path, '-' (stdin), or inline string into a 32-byte seed."""
    candidate = raw_text_or_path.strip()
    if not candidate:
        raise ValueError("Ed25519 private key is empty.")

    if candidate == "-":
        content = sys.stdin.read().strip()
    else:
        path = Path(candidate)
        if "\n" not in candidate and path.is_file():
            content = path.read_text(encoding="utf-8").strip()
        else:
            content = candidate

    if not content:
        raise ValueError("Ed25519 private key content is empty.")

    if "-----BEGIN" in content:
        der = _pem_to_der(content.encode("ascii"))
        if der.startswith(ED25519_PKCS8_PREFIX) and len(der) == len(ED25519_PKCS8_PREFIX) + 32:
            return der[len(ED25519_PKCS8_PREFIX) :]
        crypto = _try_import_cryptography()
        if crypto is not None:
            _, _, serialization = crypto
            key = serialization.load_pem_private_key(content.encode("ascii"), password=None)
            return key.private_bytes(
                encoding=serialization.Encoding.Raw,
                format=serialization.PrivateFormat.Raw,
                encryption_algorithm=serialization.NoEncryption(),
            )
        raise ValueError("Unsupported PEM Ed25519 private key format.")

    try:
        raw = base64.b64decode(content, validate=True)
    except Exception as exc:
        raise ValueError(f"Invalid Base64 Ed25519 private key: {exc}") from exc

    if len(raw) == 32:
        return raw
    if len(raw) == 64:
        seed, embedded_pub = raw[:32], raw[32:]
        derived_pub = derive_public_key_bytes(seed)
        if embedded_pub != derived_pub:
            raise ValueError("64-byte Ed25519 private key has mismatched embedded public key.")
        return seed
    raise ValueError(
        f"Ed25519 private key must decode to 32 bytes (Sparkle seed) or 64 bytes (got {len(raw)} bytes)."
    )


def parse_public_key_bytes(raw_text_or_path: str) -> bytes:
    """Parse an Ed25519 public key from file path or inline string into 32 raw bytes."""
    candidate = raw_text_or_path.strip()
    if not candidate:
        raise ValueError("Ed25519 public key is empty.")

    path = Path(candidate)
    if "\n" not in candidate and path.is_file():
        content = path.read_text(encoding="utf-8").strip()
    else:
        content = candidate

    if "-----BEGIN" in content:
        der = _pem_to_der(content.encode("ascii"))
        if der.startswith(ED25519_SPKI_PREFIX) and len(der) == len(ED25519_SPKI_PREFIX) + 32:
            return der[len(ED25519_SPKI_PREFIX) :]
        raise ValueError("Unsupported PEM Ed25519 public key format.")

    try:
        raw = base64.b64decode(content, validate=True)
    except Exception as exc:
        raise ValueError(f"Invalid Base64 Ed25519 public key: {exc}") from exc

    if len(raw) != 32:
        raise ValueError(f"Ed25519 public key must decode to 32 bytes (got {len(raw)} bytes).")
    return raw


def derive_public_key_bytes(seed: bytes) -> bytes:
    """Derive the 32-byte Ed25519 public key from a 32-byte private seed."""
    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be 32 bytes.")

    crypto = _try_import_cryptography()
    if crypto is not None:
        Ed25519PrivateKey, _, serialization = crypto
        priv = Ed25519PrivateKey.from_private_bytes(seed)
        return priv.public_key().public_bytes(
            encoding=serialization.Encoding.Raw,
            format=serialization.PublicFormat.Raw,
        )

    priv_pem = _der_to_pem(ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY")
    with tempfile.TemporaryDirectory() as tmp:
        priv_path = Path(tmp) / "priv.pem"
        priv_path.write_bytes(priv_pem)
        proc = _run_openssl(["pkey", "-in", str(priv_path), "-pubout", "-outform", "DER"])
        der = proc.stdout
        if not der.startswith(ED25519_SPKI_PREFIX) or len(der) != len(ED25519_SPKI_PREFIX) + 32:
            raise RuntimeError("Unexpected SPKI DER length from OpenSSL Ed25519 public key derivation.")
        return der[len(ED25519_SPKI_PREFIX) :]


def sign_file_ed25519(file_path: Path, seed: bytes) -> str:
    """Sign raw file bytes with RFC 8032 PureEdDSA (Sparkle 2 `sparkle:edSignature`)."""
    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be 32 bytes.")
    if not file_path.is_file():
        raise FileNotFoundError(f"Archive not found: {file_path}")

    crypto = _try_import_cryptography()
    if crypto is not None:
        Ed25519PrivateKey, _, _ = crypto
        priv = Ed25519PrivateKey.from_private_bytes(seed)
        sig = priv.sign(file_path.read_bytes())
        return base64.b64encode(sig).decode("ascii")

    priv_pem = _der_to_pem(ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY")
    with tempfile.TemporaryDirectory() as tmp:
        priv_path = Path(tmp) / "priv.pem"
        sig_path = Path(tmp) / "sig.bin"
        priv_path.write_bytes(priv_pem)
        _run_openssl(
            [
                "pkeyutl",
                "-sign",
                "-inkey",
                str(priv_path),
                "-rawin",
                "-in",
                str(file_path),
                "-out",
                str(sig_path),
            ]
        )
        sig = sig_path.read_bytes()
        if len(sig) != 64:
            raise RuntimeError(f"Expected 64-byte Ed25519 signature, got {len(sig)} bytes.")
        return base64.b64encode(sig).decode("ascii")


def verify_file_ed25519(file_path: Path, public_key: bytes, signature_b64: str) -> bool:
    """Verify an RFC 8032 PureEdDSA Base64 signature over raw file bytes."""
    if len(public_key) != 32:
        raise ValueError("Ed25519 public key must be 32 bytes.")
    try:
        sig = base64.b64decode(signature_b64.strip(), validate=True)
    except Exception:
        return False
    if len(sig) != 64:
        return False

    crypto = _try_import_cryptography()
    if crypto is not None:
        _, Ed25519PublicKey, _ = crypto
        pub = Ed25519PublicKey.from_public_bytes(public_key)
        try:
            pub.verify(sig, file_path.read_bytes())
            return True
        except Exception:
            return False

    pub_pem = _der_to_pem(ED25519_SPKI_PREFIX + public_key, "PUBLIC KEY")
    with tempfile.TemporaryDirectory() as tmp:
        pub_path = Path(tmp) / "pub.pem"
        sig_path = Path(tmp) / "sig.bin"
        pub_path.write_bytes(pub_pem)
        sig_path.write_bytes(sig)
        proc = _run_openssl(
            [
                "pkeyutl",
                "-verify",
                "-pubin",
                "-inkey",
                str(pub_path),
                "-rawin",
                "-in",
                str(file_path),
                "-sigfile",
                str(sig_path),
            ],
            check=False,
        )
        return proc.returncode == 0


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def read_workspace_version(cargo_toml: Path) -> str:
    text = cargo_toml.read_text(encoding="utf-8")
    in_ws_pkg = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_ws_pkg = stripped == "[workspace.package]"
            continue
        if in_ws_pkg and stripped.startswith("version"):
            match = re.search(r'"([^"]+)"', stripped)
            if match:
                return match.group(1)
    raise ValueError(f"Could not find [workspace.package] version in {cargo_toml}")


def validate_version(version: str) -> str:
    value = version.strip()
    if not SEMVER_RE.match(value):
        raise ValueError(f"Invalid SemVer version '{version}' (expected e.g. 3.0.0).")
    return value


def validate_revision(revision: str | int) -> int:
    raw = str(revision).strip()
    if not raw.isdigit():
        raise ValueError(f"Invalid revision '{revision}' (expected integer 0..65535).")
    rev = int(raw)
    if rev < 0 or rev > 65535:
        raise ValueError(f"Revision out of range 0..65535: {rev}")
    return rev


def resolve_full_version(version: str, revision: int | None, full_version: str | None) -> tuple[str, int]:
    if full_version:
        fv = full_version.strip()
        if not QUAD_VERSION_RE.match(fv):
            raise ValueError(f"Invalid --full-version '{fv}' (expected x.y.z.<revision>).")
        prefix, rev_str = fv.rsplit(".", 1)
        rev = validate_revision(rev_str)
        if prefix != version:
            raise ValueError(f"--full-version '{fv}' does not match --version '{version}'.")
        if revision is not None and revision != rev:
            raise ValueError(f"--revision {revision} conflicts with --full-version '{fv}'.")
        return fv, rev

    if revision is None:
        raise ValueError("Either --revision or --full-version must be provided.")
    rev = validate_revision(revision)
    return f"{version}.{rev}", rev


def detect_archive_arch(path: Path) -> str:
    lower = path.name.lower()
    if not any(lower.endswith(ext) for ext in ALLOWED_ARCHIVE_EXTS):
        raise ValueError(
            f"Unsupported macOS archive extension for '{path.name}' "
            f"(expected one of {', '.join(ALLOWED_ARCHIVE_EXTS)})."
        )
    tokens = [tok for tok in re.split(r"[^a-z0-9]+", lower) if tok]
    # Recombine x86_64 which splits on '_'
    if "x86_64" in lower:
        tokens.append("x86_64")
    matched: list[str] = []
    for arch, aliases in ARCH_PATTERNS.items():
        if any(alias in tokens for alias in aliases):
            matched.append(arch)
    if len(matched) != 1:
        raise ValueError(
            f"Could not unambiguously infer macOS architecture from '{path.name}' "
            f"(matched={matched}; include 'universal', 'arm64', or 'x86_64' in filename)."
        )
    return matched[0]


def validate_base_url(base_url: str, *, allow_http: bool = False) -> str:
    parsed = urllib.parse.urlparse(base_url.strip())
    allowed_schemes = ("https", "http") if allow_http else ("https",)
    if parsed.scheme.lower() not in allowed_schemes or not parsed.netloc:
        raise ValueError(
            f"Invalid --base-url '{base_url}' (must be a valid {' or '.join(allowed_schemes)} URL)."
        )
    return base_url.strip().rstrip("/")


def build_appcast_xml(
    *,
    artifacts: list[ArchiveArtifact],
    version: str,
    full_version: str,
    min_system_version: str,
    release_notes_url: str,
    channel_title: str = "CrossPaste macOS Updates",
    channel_description: str = "CrossPaste Desktop native macOS release feed.",
    pub_date: str | None = None,
    emit_hardware_requirements: bool = True,
) -> str:
    """Render a Sparkle 2 compliant RSS 2.0 appcast document."""
    if not artifacts:
        raise ValueError("At least one archive artifact is required.")

    ET.register_namespace("sparkle", SPARKLE_NS)
    rss = ET.Element("rss", {"version": "2.0"})
    channel = ET.SubElement(rss, "channel")
    ET.SubElement(channel, "title").text = channel_title
    ET.SubElement(channel, "description").text = channel_description
    ET.SubElement(channel, "language").text = "en"

    formatted_date = pub_date or email.utils.format_datetime(
        datetime.datetime.now(datetime.timezone.utc)
    )

    ordered = sorted(artifacts, key=lambda a: ARCH_ORDER.get(a.arch, 99))
    for art in ordered:
        item = ET.SubElement(channel, "item")
        arch_label = "" if art.arch == "universal" else f" ({art.arch})"
        ET.SubElement(item, "title").text = f"CrossPaste {version}{arch_label}"
        ET.SubElement(item, "pubDate").text = formatted_date
        ET.SubElement(item, f"{{{SPARKLE_NS}}}version").text = full_version
        ET.SubElement(item, f"{{{SPARKLE_NS}}}shortVersionString").text = version
        ET.SubElement(item, f"{{{SPARKLE_NS}}}minimumSystemVersion").text = min_system_version
        if release_notes_url:
            ET.SubElement(item, f"{{{SPARKLE_NS}}}releaseNotesLink").text = release_notes_url
        if emit_hardware_requirements and art.arch == "arm64":
            ET.SubElement(item, f"{{{SPARKLE_NS}}}hardwareRequirements").text = "arm64"
        ET.SubElement(
            item,
            "enclosure",
            {
                "url": art.url,
                "length": str(art.length),
                "type": "application/octet-stream",
                f"{{{SPARKLE_NS}}}edSignature": art.signature,
                f"{{{SPARKLE_NS}}}os": "macos",
            },
        )

    ET.indent(rss, space="  ")
    return '<?xml version="1.0" encoding="utf-8"?>\n' + ET.tostring(rss, encoding="unicode") + "\n"


def format_metadata_properties(version: str, revision: int) -> str:
    return f"app.version = {version}\napp.revision = {revision}\n"


def format_desktop_json(version: str, revision: int) -> str:
    return json.dumps({"version": version, "revision": str(revision)}, indent=2) + "\n"


def write_checksum_file(paths: list[Path], out_path: Path) -> None:
    dedup: dict[str, Path] = {}
    for p in paths:
        if not p.is_file():
            raise FileNotFoundError(f"Checksum input file not found: {p}")
        dedup[p.name] = p
    lines = [f"{sha256_file(dedup[name])}  {name}\n" for name in sorted(dedup.keys())]
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text("".join(lines), encoding="utf-8")


def verify_appcast_file(
    *,
    appcast_path: Path,
    public_key: bytes,
    artifacts_dir: Path,
    expected_version: str | None = None,
    expected_full_version: str | None = None,
    allow_http: bool = False,
) -> list[str]:
    """Verify an appcast XML/RSS file against public key and archive files on disk."""
    if not appcast_path.is_file():
        raise FileNotFoundError(f"Appcast file not found: {appcast_path}")
    if not artifacts_dir.is_dir():
        raise NotADirectoryError(f"Artifacts directory not found: {artifacts_dir}")

    tree = ET.parse(appcast_path)
    root = tree.getroot()
    if root.tag != "rss":
        raise ValueError(f"Expected <rss> root element in {appcast_path}, got <{root.tag}>.")
    channel = root.find("channel")
    if channel is None:
        raise ValueError(f"Missing <channel> element in {appcast_path}.")

    items = channel.findall("item")
    if not items:
        raise ValueError(f"No <item> entries found in {appcast_path}.")

    allowed_schemes = ("https", "http") if allow_http else ("https",)
    verified_files: list[str] = []
    seen_arches: list[str] = []

    for idx, item in enumerate(items):
        ver_el = item.find(f"{{{SPARKLE_NS}}}version")
        short_el = item.find(f"{{{SPARKLE_NS}}}shortVersionString")
        min_os_el = item.find(f"{{{SPARKLE_NS}}}minimumSystemVersion")
        hw_el = item.find(f"{{{SPARKLE_NS}}}hardwareRequirements")
        enc = item.find("enclosure")

        if ver_el is None or not (ver_el.text or "").strip():
            raise ValueError(f"Item #{idx + 1} in {appcast_path} missing sparkle:version.")
        if short_el is None or not (short_el.text or "").strip():
            raise ValueError(f"Item #{idx + 1} in {appcast_path} missing sparkle:shortVersionString.")
        if min_os_el is None or not MIN_OS_RE.match((min_os_el.text or "").strip()):
            raise ValueError(f"Item #{idx + 1} in {appcast_path} has invalid sparkle:minimumSystemVersion.")
        if enc is None:
            raise ValueError(f"Item #{idx + 1} in {appcast_path} missing <enclosure>.")

        item_full_ver = ver_el.text.strip()
        item_short_ver = short_el.text.strip()
        if expected_full_version and item_full_ver != expected_full_version:
            raise ValueError(
                f"Item #{idx + 1} sparkle:version '{item_full_ver}' != expected '{expected_full_version}'."
            )
        if expected_version and item_short_ver != expected_version:
            raise ValueError(
                f"Item #{idx + 1} sparkle:shortVersionString '{item_short_ver}' != expected '{expected_version}'."
            )

        url = (enc.attrib.get("url") or "").strip()
        parsed_url = urllib.parse.urlparse(url)
        if parsed_url.scheme.lower() not in allowed_schemes or not parsed_url.netloc:
            raise ValueError(f"Item #{idx + 1} enclosure URL '{url}' has disallowed scheme or empty host.")

        os_attr = (enc.attrib.get(f"{{{SPARKLE_NS}}}os") or "").strip()
        if os_attr != "macos":
            raise ValueError(f"Item #{idx + 1} enclosure sparkle:os must be 'macos' (got '{os_attr}').")

        sig = (enc.attrib.get(f"{{{SPARKLE_NS}}}edSignature") or "").strip()
        if not sig:
            raise ValueError(f"Item #{idx + 1} enclosure missing sparkle:edSignature.")

        length_raw = (enc.attrib.get("length") or "").strip()
        if not length_raw.isdigit():
            raise ValueError(f"Item #{idx + 1} enclosure has invalid length '{length_raw}'.")
        declared_length = int(length_raw)

        filename = Path(urllib.parse.unquote(parsed_url.path)).name
        artifact_path = artifacts_dir / filename
        if not artifact_path.is_file():
            raise FileNotFoundError(
                f"Enclosure artifact '{filename}' referenced by {appcast_path} not found in {artifacts_dir}."
            )

        actual_length = artifact_path.stat().st_size
        if actual_length != declared_length:
            raise ValueError(
                f"Length mismatch for '{filename}': appcast declares {declared_length}, disk has {actual_length}."
            )

        if not verify_file_ed25519(artifact_path, public_key, sig):
            raise ValueError(f"Ed25519 signature verification failed for '{filename}'.")

        arch = detect_archive_arch(artifact_path)
        seen_arches.append(arch)
        hw_text = (hw_el.text or "").strip().lower() if hw_el is not None else ""
        if len(items) > 1:
            if arch == "arm64" and "arm64" not in hw_text:
                raise ValueError(
                    f"Multi-item feed arm64 entry '{filename}' must declare <sparkle:hardwareRequirements>arm64</sparkle:hardwareRequirements>."
                )
            if arch == "x86_64" and "arm64" in hw_text:
                raise ValueError(
                    f"Multi-item feed x86_64 entry '{filename}' must not require arm64 hardware."
                )
        elif arch == "universal" and "arm64" in hw_text:
            raise ValueError(f"Universal archive '{filename}' must not declare arm64 hardwareRequirements.")

        verified_files.append(filename)

    if len(seen_arches) > 1:
        if "universal" in seen_arches:
            raise ValueError("Appcast mixes universal and per-architecture items.")
        if len(set(seen_arches)) != len(seen_arches):
            raise ValueError(f"Appcast contains duplicate architectures: {seen_arches}.")
        if "arm64" in seen_arches and "x86_64" in seen_arches:
            if seen_arches.index("arm64") > seen_arches.index("x86_64"):
                raise ValueError(
                    "In a split-architecture Sparkle 2 appcast, arm64 must precede x86_64 so Apple Silicon picks arm64."
                )

    return verified_files


def verify_checksum_file(checksum_path: Path, artifacts_dir: Path) -> int:
    if not checksum_path.is_file():
        raise FileNotFoundError(f"Checksum file not found: {checksum_path}")
    count = 0
    for line_no, line in enumerate(checksum_path.read_text(encoding="utf-8").splitlines(), start=1):
        stripped = line.strip()
        if not stripped:
            continue
        match = re.match(r"^([0-9a-fA-F]{64})\s+(.+)$", stripped)
        if not match:
            raise ValueError(f"Malformed checksum line {line_no} in {checksum_path}: {line}")
        expected_hash, filename = match.group(1).lower(), match.group(2).strip()
        target = artifacts_dir / filename
        if not target.is_file():
            raise FileNotFoundError(f"Checksum target '{filename}' not found in {artifacts_dir}.")
        actual_hash = sha256_file(target)
        if actual_hash != expected_hash:
            raise ValueError(
                f"SHA-256 mismatch for '{filename}': expected {expected_hash}, got {actual_hash}."
            )
        count += 1
    if count == 0:
        raise ValueError(f"Checksum file is empty: {checksum_path}")
    return count


def cmd_keygen(args: argparse.Namespace) -> int:
    seed = os.urandom(32)
    pub = derive_public_key_bytes(seed)
    priv_b64 = base64.b64encode(seed).decode("ascii")
    pub_b64 = base64.b64encode(pub).decode("ascii")

    priv_out = Path(args.private_out)
    pub_out = Path(args.public_out)
    priv_out.parent.mkdir(parents=True, exist_ok=True)
    pub_out.parent.mkdir(parents=True, exist_ok=True)

    priv_out.write_text(priv_b64 + "\n", encoding="utf-8")
    try:
        os.chmod(priv_out, 0o600)
    except OSError:
        pass
    pub_out.write_text(pub_b64 + "\n", encoding="utf-8")

    print(f"Generated Sparkle 2 Ed25519 private seed: {priv_out}")
    print(f"Generated Sparkle 2 SUPublicEDKey:       {pub_out} ({pub_b64})")
    return 0


def cmd_pubkey(args: argparse.Namespace) -> int:
    seed = parse_private_key_seed(args.private_key)
    pub_b64 = base64.b64encode(derive_public_key_bytes(seed)).decode("ascii")
    print(pub_b64)
    return 0


def cmd_sign(args: argparse.Namespace) -> int:
    seed = parse_private_key_seed(args.private_key)
    archive = Path(args.archive)
    sig = sign_file_ed25519(archive, seed)
    length = archive.stat().st_size
    if args.print_only_signature:
        print(sig)
    else:
        print(f'sparkle:edSignature="{sig}" length="{length}"')
    return 0


def cmd_generate(args: argparse.Namespace) -> int:
    version = validate_version(args.version)
    if args.cargo_toml:
        ws_ver = read_workspace_version(Path(args.cargo_toml))
        if ws_ver != version:
            raise ValueError(
                f"--version '{version}' does not match {args.cargo_toml} workspace version '{ws_ver}'."
            )

    full_version, revision = resolve_full_version(version, args.revision, args.full_version)
    if not MIN_OS_RE.match(args.min_system_version.strip()):
        raise ValueError(f"Invalid --min-system-version '{args.min_system_version}'.")
    base_url = validate_base_url(args.base_url, allow_http=args.allow_http)

    seed = parse_private_key_seed(args.private_key)
    pub = derive_public_key_bytes(seed)

    artifacts: list[ArchiveArtifact] = []
    seen_arches: set[str] = set()
    for raw_path in args.archive:
        path = Path(raw_path)
        if not path.is_file():
            raise FileNotFoundError(f"Archive file not found: {path}")
        arch = detect_archive_arch(path)
        if arch in seen_arches:
            raise ValueError(f"Duplicate macOS archive architecture '{arch}' ({path.name}).")
        seen_arches.add(arch)

        sig = sign_file_ed25519(path, seed)
        if not verify_file_ed25519(path, pub, sig):
            raise RuntimeError(f"Self-verification failed after signing {path.name}.")

        url = f"{base_url}/{urllib.parse.quote(path.name)}"
        artifacts.append(
            ArchiveArtifact(
                path=path,
                arch=arch,
                url=url,
                signature=sig,
                length=path.stat().st_size,
                sha256=sha256_file(path),
            )
        )

    if "universal" in seen_arches and len(seen_arches) > 1:
        raise ValueError(
            "Cannot mix a 'universal' archive with per-architecture ('arm64'/'x86_64') archives in one feed."
        )

    release_notes_url = (
        args.release_notes_url
        or f"https://github.com/CrossPaste/crosspaste-desktop/releases/tag/{full_version}"
    )

    xml_text = build_appcast_xml(
        artifacts=artifacts,
        version=version,
        full_version=full_version,
        min_system_version=args.min_system_version.strip(),
        release_notes_url=release_notes_url,
    )
    out_path = Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(xml_text, encoding="utf-8")
    print(f"Wrote Sparkle 2 appcast: {out_path} ({len(artifacts)} item(s))")

    # Optional legacy Conveyor per-arch RSS migration feeds (`appcast-aarch64.rss`, `appcast-amd64.rss`).
    if args.legacy_rss_dir:
        legacy_dir = Path(args.legacy_rss_dir)
        legacy_dir.mkdir(parents=True, exist_ok=True)
        legacy_seed = (
            parse_private_key_seed(args.legacy_private_key) if args.legacy_private_key else seed
        )
        legacy_pub = derive_public_key_bytes(legacy_seed)
        by_arch = {a.arch: a for a in artifacts}

        legacy_targets = [
            ("appcast-aarch64.rss", by_arch.get("arm64") or by_arch.get("universal")),
            ("appcast-amd64.rss", by_arch.get("x86_64") or by_arch.get("universal")),
        ]
        for filename, art in legacy_targets:
            if art is None:
                continue
            legacy_sig = (
                art.signature
                if legacy_seed == seed
                else sign_file_ed25519(art.path, legacy_seed)
            )
            if not verify_file_ed25519(art.path, legacy_pub, legacy_sig):
                raise RuntimeError(f"Self-verification failed for legacy feed {filename}.")
            legacy_art = ArchiveArtifact(
                path=art.path,
                arch=art.arch,
                url=art.url,
                signature=legacy_sig,
                length=art.length,
                sha256=art.sha256,
            )
            legacy_xml = build_appcast_xml(
                artifacts=[legacy_art],
                version=version,
                full_version=full_version,
                min_system_version=args.min_system_version.strip(),
                release_notes_url=release_notes_url,
                emit_hardware_requirements=False,
            )
            target_file = legacy_dir / filename
            target_file.write_text(legacy_xml, encoding="utf-8")
            print(f"Wrote legacy Conveyor migration feed: {target_file}")

    if args.metadata_out:
        meta_path = Path(args.metadata_out)
        meta_path.parent.mkdir(parents=True, exist_ok=True)
        meta_path.write_text(format_metadata_properties(version, revision), encoding="utf-8")
        print(f"Wrote metadata.properties: {meta_path}")

    if args.desktop_json_out:
        dj_path = Path(args.desktop_json_out)
        dj_path.parent.mkdir(parents=True, exist_ok=True)
        dj_path.write_text(format_desktop_json(version, revision), encoding="utf-8")
        print(f"Wrote desktop.json: {dj_path}")

    if args.checksum_out:
        checksum_inputs = [a.path for a in artifacts] + [Path(p) for p in args.checksum_extra]
        write_checksum_file(checksum_inputs, Path(args.checksum_out))
        print(f"Wrote checksum.txt: {args.checksum_out} ({len(checksum_inputs)} file(s))")

    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    pub = parse_public_key_bytes(args.public_key)
    artifacts_dir = Path(args.artifacts_dir)
    verified = verify_appcast_file(
        appcast_path=Path(args.appcast),
        public_key=pub,
        artifacts_dir=artifacts_dir,
        expected_version=args.version,
        expected_full_version=args.full_version,
        allow_http=args.allow_http,
    )
    print(f"Verified {args.appcast}: OK ({', '.join(verified)})")

    if args.legacy_rss_dir:
        legacy_dir = Path(args.legacy_rss_dir)
        legacy_pub = (
            parse_public_key_bytes(args.legacy_public_key) if args.legacy_public_key else pub
        )
        found_legacy = 0
        for name in ("appcast-aarch64.rss", "appcast-amd64.rss"):
            feed_path = legacy_dir / name
            if feed_path.is_file():
                files = verify_appcast_file(
                    appcast_path=feed_path,
                    public_key=legacy_pub,
                    artifacts_dir=artifacts_dir,
                    expected_version=args.version,
                    expected_full_version=args.full_version,
                    allow_http=args.allow_http,
                )
                print(f"Verified legacy feed {feed_path}: OK ({', '.join(files)})")
                found_legacy += 1
        if found_legacy == 0:
            raise FileNotFoundError(
                f"No legacy appcast-{{aarch64,amd64}}.rss files found in {legacy_dir}."
            )

    if args.metadata:
        meta_text = Path(args.metadata).read_text(encoding="utf-8")
        vals: dict[str, str] = {}
        for line in meta_text.splitlines():
            if "=" in line and not line.strip().startswith("#"):
                k, v = line.split("=", 1)
                vals[k.strip()] = v.strip()
        if "app.version" not in vals or "app.revision" not in vals:
            raise ValueError(f"{args.metadata} missing app.version or app.revision.")
        if args.version and vals["app.version"] != args.version:
            raise ValueError(
                f"{args.metadata} app.version '{vals['app.version']}' != expected '{args.version}'."
            )
        if args.full_version and f"{vals['app.version']}.{vals['app.revision']}" != args.full_version:
            raise ValueError(
                f"{args.metadata} full version '{vals['app.version']}.{vals['app.revision']}' "
                f"!= expected '{args.full_version}'."
            )
        print(f"Verified metadata.properties: OK ({vals['app.version']}.{vals['app.revision']})")

    if args.desktop_json:
        dj = json.loads(Path(args.desktop_json).read_text(encoding="utf-8"))
        if "version" not in dj or "revision" not in dj:
            raise ValueError(f"{args.desktop_json} missing version or revision.")
        if args.version and dj["version"] != args.version:
            raise ValueError(
                f"{args.desktop_json} version '{dj['version']}' != expected '{args.version}'."
            )
        if args.full_version and f"{dj['version']}.{dj['revision']}" != args.full_version:
            raise ValueError(
                f"{args.desktop_json} full version '{dj['version']}.{dj['revision']}' "
                f"!= expected '{args.full_version}'."
            )
        print(f"Verified desktop.json: OK ({dj['version']}.{dj['revision']})")

    if args.checksum:
        count = verify_checksum_file(Path(args.checksum), artifacts_dir)
        print(f"Verified checksum.txt: OK ({count} file(s))")

    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Generate, sign, and verify Sparkle 2 macOS appcast feeds and release metadata."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_keygen = sub.add_parser("keygen", help="Generate a Sparkle 2 Ed25519 keypair.")
    p_keygen.add_argument("--private-out", required=True, help="Output file for Base64 32-byte private seed.")
    p_keygen.add_argument("--public-out", required=True, help="Output file for Base64 SUPublicEDKey.")
    p_keygen.set_defaults(func=cmd_keygen)

    p_pub = sub.add_parser("pubkey", help="Derive Base64 SUPublicEDKey from a private key.")
    p_pub.add_argument("--private-key", required=True, help="Private key file, inline Base64/PEM, or '-' for stdin.")
    p_pub.set_defaults(func=cmd_pubkey)

    p_sign = sub.add_parser("sign", help="Compute Sparkle 2 sparkle:edSignature and length for an archive.")
    p_sign.add_argument("--archive", required=True, help="Path to .zip or .dmg update archive.")
    p_sign.add_argument("--private-key", required=True, help="Private key file, inline Base64/PEM, or '-' for stdin.")
    p_sign.add_argument("-p", "--print-only-signature", action="store_true", help="Print only the Base64 signature.")
    p_sign.set_defaults(func=cmd_sign)

    p_gen = sub.add_parser("generate", help="Sign archives and emit Sparkle 2 appcast-macos.xml + release metadata.")
    p_gen.add_argument("--version", required=True, help="SemVer version (e.g. 3.0.0).")
    p_gen.add_argument("--revision", type=int, help="Numeric revision 0..65535 (CFBundleVersion = version.revision).")
    p_gen.add_argument("--full-version", help="Explicit 4-part CFBundleVersion (e.g. 3.0.0.1).")
    p_gen.add_argument("--cargo-toml", help="Optional Cargo.toml path to enforce workspace version alignment.")
    p_gen.add_argument("--base-url", required=True, help="Public HTTPS base URL hosting the release archives.")
    p_gen.add_argument("--allow-http", action="store_true", help="Allow http:// URLs (for local testing only).")
    p_gen.add_argument("--min-system-version", default="14.0", help="Sparkle minimumSystemVersion (default: 14.0).")
    p_gen.add_argument("--release-notes-url", help="Override sparkle:releaseNotesLink URL.")
    p_gen.add_argument("--archive", action="append", required=True, help="Archive file (.zip/.dmg); repeatable.")
    p_gen.add_argument("--private-key", required=True, help="Ed25519 private key file, inline string, or '-' for stdin.")
    p_gen.add_argument("--output", required=True, help="Output path for appcast-macos.xml.")
    p_gen.add_argument("--legacy-rss-dir", help="Optional directory to also emit legacy Conveyor appcast-{aarch64,amd64}.rss.")
    p_gen.add_argument("--legacy-private-key", help="Optional separate Ed25519 key for legacy Conveyor RSS migration feeds.")
    p_gen.add_argument("--metadata-out", help="Optional output path for metadata.properties.")
    p_gen.add_argument("--desktop-json-out", help="Optional output path for desktop.json.")
    p_gen.add_argument("--checksum-out", help="Optional output path for SHA-256 checksum.txt.")
    p_gen.add_argument("--checksum-extra", action="append", default=[], help="Extra files to include in checksum.txt (e.g. .dmg).")
    p_gen.set_defaults(func=cmd_generate)

    p_ver = sub.add_parser("verify", help="Verify appcast XML, Ed25519 signatures, metadata, and checksums.")
    p_ver.add_argument("--appcast", required=True, help="Path to appcast-macos.xml.")
    p_ver.add_argument("--public-key", required=True, help="Base64 SUPublicEDKey string or file path.")
    p_ver.add_argument("--artifacts-dir", required=True, help="Directory containing the referenced archive files.")
    p_ver.add_argument("--version", help="Expected sparkle:shortVersionString.")
    p_ver.add_argument("--full-version", help="Expected sparkle:version.")
    p_ver.add_argument("--allow-http", action="store_true", help="Allow http:// enclosure URLs (local testing only).")
    p_ver.add_argument("--legacy-rss-dir", help="Optional directory containing legacy appcast-{aarch64,amd64}.rss to verify.")
    p_ver.add_argument("--legacy-public-key", help="Optional separate public key for legacy RSS feeds.")
    p_ver.add_argument("--metadata", help="Optional metadata.properties to verify.")
    p_ver.add_argument("--desktop-json", help="Optional desktop.json to verify.")
    p_ver.add_argument("--checksum", help="Optional checksum.txt to verify.")
    p_ver.set_defaults(func=cmd_verify)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
