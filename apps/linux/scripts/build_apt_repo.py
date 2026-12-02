#!/usr/bin/env python3
"""Build a standards-compliant, multi-arch GPG-signed APT repository from .deb packages.

Pure Python implementation for reading Debian `ar` archives and generating `Packages`
(`Packages`, `Packages.gz`, `Packages.xz`) and `Release` metadata, plus optional GPG
signing (`Release.gpg`, `InRelease`, `crosspaste-archive-keyring.gpg/.asc`). Does not
require `apt-utils` or `reprepro`, and runs cleanly across Linux and macOS (for tests).
"""

from __future__ import annotations

import argparse
import email.utils
import gzip
import hashlib
import io
import lzma
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path


@dataclass(frozen=True)
class DebPackageInfo:
    source_path: Path
    filename: str
    package: str
    version: str
    architecture: str
    control_text: str
    size: int
    md5: str
    sha1: str
    sha256: str
    embedded_keyring: bytes | None


def _iter_ar_members(deb_bytes: bytes) -> list[tuple[str, bytes]]:
    """Parse a Debian `.deb` `ar` archive into `(member_name, payload)` pairs."""
    if not deb_bytes.startswith(b"!<arch>\n"):
        raise ValueError("Not a valid Debian ar archive (missing !<arch> magic)")
    pos = 8
    total = len(deb_bytes)
    members: list[tuple[str, bytes]] = []
    while pos < total:
        if pos + 60 > total:
            raise ValueError("Truncated ar member header")
        header = deb_bytes[pos : pos + 60]
        if header[58:60] != b"`\n":
            raise ValueError(f"Invalid ar header trailer at offset {pos}")
        name = header[0:16].decode("ascii", errors="strict").rstrip(" /")
        size_str = header[48:58].decode("ascii", errors="strict").strip()
        size = int(size_str)
        pos += 60
        if pos + size > total:
            raise ValueError(f"Truncated ar member payload for {name}")
        data = deb_bytes[pos : pos + size]
        pos += size
        if pos % 2 == 1:
            pos += 1
        members.append((name, data))
    return members


def _open_tar_bytes(member_name: str, payload: bytes) -> tarfile.TarFile:
    if member_name.endswith(".tar.gz"):
        return tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz")
    if member_name.endswith(".tar.xz"):
        return tarfile.open(fileobj=io.BytesIO(payload), mode="r:xz")
    if member_name.endswith(".tar"):
        return tarfile.open(fileobj=io.BytesIO(payload), mode="r:")
    if member_name.endswith(".tar.zst"):
        zstd = shutil.which("zstd")
        if not zstd:
            raise ValueError(
                f"Cannot decompress {member_name}: zstd binary not installed"
            )
        proc = subprocess.run(
            [zstd, "-dc"],
            input=payload,
            check=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        return tarfile.open(fileobj=io.BytesIO(proc.stdout), mode="r:")
    raise ValueError(f"Unsupported tar compression in .deb member: {member_name}")


def inspect_deb(deb_path: Path) -> DebPackageInfo:
    raw = deb_path.read_bytes()
    members = dict(_iter_ar_members(raw))
    if "debian-binary" not in members:
        raise ValueError(f"{deb_path}: missing debian-binary member")

    control_member = next(
        (name for name in members if name.startswith("control.tar")), None
    )
    if control_member is None:
        raise ValueError(f"{deb_path}: missing control.tar.* member")

    control_text: str | None = None
    with _open_tar_bytes(control_member, members[control_member]) as tf:
        for entry in tf.getmembers():
            norm = entry.name.lstrip("./")
            if norm == "control" and entry.isfile():
                extracted = tf.extractfile(entry)
                if extracted is not None:
                    control_text = extracted.read().decode("utf-8")
                    break
    if not control_text:
        raise ValueError(f"{deb_path}: control file not found inside {control_member}")

    fields: dict[str, str] = {}
    for line in control_text.splitlines():
        if not line or line[0].isspace():
            continue
        if ":" in line:
            key, val = line.split(":", 1)
            fields[key.strip()] = val.strip()

    package = fields.get("Package", "").strip()
    version = fields.get("Version", "").strip()
    arch = fields.get("Architecture", "").strip()
    if not package or not version or not arch:
        raise ValueError(
            f"{deb_path}: control file missing required Package/Version/Architecture fields"
        )

    embedded_keyring: bytes | None = None
    data_member = next((name for name in members if name.startswith("data.tar")), None)
    if data_member is not None:
        with _open_tar_bytes(data_member, members[data_member]) as tf:
            for entry in tf.getmembers():
                norm = entry.name.lstrip("./")
                if (
                    norm == "usr/share/keyrings/crosspaste-archive-keyring.gpg"
                    and entry.isfile()
                ):
                    extracted = tf.extractfile(entry)
                    if extracted is not None:
                        embedded_keyring = extracted.read()
                    break

    return DebPackageInfo(
        source_path=deb_path,
        filename=deb_path.name,
        package=package,
        version=version,
        architecture=arch,
        control_text=control_text.strip(),
        size=len(raw),
        md5=hashlib.md5(raw).hexdigest(),
        sha1=hashlib.sha1(raw).hexdigest(),
        sha256=hashlib.sha256(raw).hexdigest(),
        embedded_keyring=embedded_keyring,
    )


def _format_packages_stanza(pkg: DebPackageInfo, pool_rel_path: str) -> str:
    # Strip any pre-existing archive index fields before appending canonical ones.
    drop_prefixes = ("Filename:", "Size:", "MD5sum:", "SHA1:", "SHA256:")
    lines = [
        line
        for line in pkg.control_text.splitlines()
        if not line.startswith(drop_prefixes)
    ]
    lines.extend(
        [
            f"Filename: {pool_rel_path}",
            f"Size: {pkg.size}",
            f"MD5sum: {pkg.md5}",
            f"SHA1: {pkg.sha1}",
            f"SHA256: {pkg.sha256}",
        ]
    )
    return "\n".join(lines) + "\n"


def _import_gpg_key(key_material: str, gnupghome: Path) -> str:
    gnupghome.chmod(0o700)
    (gnupghome / "gpg.conf").write_text(
        "batch\nyes\npinentry-mode loopback\n", encoding="utf-8"
    )
    (gnupghome / "gpg-agent.conf").write_text(
        "allow-loopback-pinentry\n", encoding="utf-8"
    )
    env = {**os.environ, "GNUPGHOME": str(gnupghome)}
    subprocess.run(
        ["gpg", "--batch", "--quiet", "--import"],
        input=key_material.encode("utf-8"),
        env=env,
        check=True,
    )
    proc = subprocess.run(
        ["gpg", "--batch", "--with-colons", "--list-secret-keys"],
        env=env,
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    )
    for line in proc.stdout.splitlines():
        parts = line.split(":")
        if parts and parts[0] == "fpr" and len(parts) > 9 and parts[9]:
            return parts[9]
    raise RuntimeError("No secret key fingerprint found after GPG import")


def build_apt_repo(
    deb_paths: list[Path],
    output_dir: Path,
    *,
    suite: str = "stable",
    component: str = "main",
    origin: str = "CrossPaste",
    label: str = "CrossPaste",
    signing_key_armored: str | None = None,
) -> Path:
    if not deb_paths:
        raise ValueError("No .deb files provided")

    packages: list[DebPackageInfo] = [inspect_deb(p) for p in sorted(deb_paths)]

    seen_keys: set[tuple[str, str, str]] = set()
    by_arch: dict[str, list[DebPackageInfo]] = {}
    for pkg in packages:
        key = (pkg.package, pkg.version, pkg.architecture)
        if key in seen_keys:
            raise ValueError(
                f"Duplicate package entry in APT repo inputs: {pkg.package} {pkg.version} ({pkg.architecture})"
            )
        seen_keys.add(key)
        by_arch.setdefault(pkg.architecture, []).append(pkg)

    raw_name = output_dir.name
    if raw_name in ("", ".", ".."):
        raise ValueError(f"Refusing unsafe repository output directory: {output_dir}")
    parent_resolved = output_dir.parent.resolve()
    output_target = parent_resolved / raw_name
    if output_target == output_target.parent:
        raise ValueError(f"Refusing unsafe repository output directory: {output_dir}")
    if output_target.is_symlink():
        raise ValueError(
            f"Refusing symlink repository output directory: {output_dir}"
        )

    for pkg in packages:
        src_resolved = pkg.source_path.resolve()
        if src_resolved == output_target or output_target in src_resolved.parents:
            raise ValueError(
                f"Output directory ({output_target}) must not overlap input package ({src_resolved})"
            )

    parent_resolved.mkdir(parents=True, exist_ok=True)
    staging_dir = Path(
        tempfile.mkdtemp(
            prefix=f".{output_target.name}.staging-",
            dir=parent_resolved,
        )
    )

    gnupghome_obj: tempfile.TemporaryDirectory[str] | None = None
    gpg_fpr: str | None = None
    gpg_env: dict[str, str] | None = None
    exported_keyring: bytes | None = None
    swapped = False

    try:
        if signing_key_armored is not None:
            if not shutil.which("gpg"):
                raise RuntimeError("gpg is required to sign the APT repository")
            gnupghome_obj = tempfile.TemporaryDirectory(prefix="cp-apt-gpg-")
            gnupghome = Path(gnupghome_obj.name)
            gpg_fpr = _import_gpg_key(signing_key_armored, gnupghome)
            gpg_env = {**os.environ, "GNUPGHOME": str(gnupghome)}

            exported_keyring = subprocess.run(
                ["gpg", "--batch", "--export", gpg_fpr],
                env=gpg_env,
                check=True,
                stdout=subprocess.PIPE,
            ).stdout
            exported_armored = subprocess.run(
                ["gpg", "--batch", "--armor", "--export", gpg_fpr],
                env=gpg_env,
                check=True,
                stdout=subprocess.PIPE,
            ).stdout

            for pkg in packages:
                if (
                    pkg.embedded_keyring is not None
                    and pkg.embedded_keyring != exported_keyring
                ):
                    raise ValueError(
                        f"{pkg.filename} embeds a different APT archive keyring than the signing key"
                    )

            (staging_dir / "crosspaste-archive-keyring.gpg").write_bytes(
                exported_keyring
            )
            (staging_dir / "crosspaste-archive-keyring.asc").write_bytes(
                exported_armored
            )

        dist_dir = staging_dir / "dists" / suite
        dist_dir.mkdir(parents=True, exist_ok=True)

        # Copy .debs into standard pool layout and collect index files per architecture.
        indexed_files: list[tuple[str, bytes]] = []
        architectures = sorted(by_arch.keys())

        for arch in architectures:
            arch_pkgs = sorted(
                by_arch[arch], key=lambda p: (p.package, p.version, p.filename)
            )
            stanzas: list[str] = []
            for pkg in arch_pkgs:
                prefix = pkg.package[0].lower()
                pool_rel = f"pool/{component}/{prefix}/{pkg.package}/{pkg.filename}"
                pool_dst = staging_dir / pool_rel
                pool_dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(pkg.source_path, pool_dst)
                stanzas.append(_format_packages_stanza(pkg, pool_rel))

            packages_raw = "\n".join(stanzas).encode("utf-8")
            packages_gz = gzip.compress(packages_raw, mtime=0)
            packages_xz = lzma.compress(packages_raw)

            binary_rel_dir = f"{component}/binary-{arch}"
            binary_dir = dist_dir / binary_rel_dir
            binary_dir.mkdir(parents=True, exist_ok=True)

            for name, content in (
                ("Packages", packages_raw),
                ("Packages.gz", packages_gz),
                ("Packages.xz", packages_xz),
            ):
                (binary_dir / name).write_bytes(content)
                indexed_files.append((f"{binary_rel_dir}/{name}", content))

        now_rfc2822 = email.utils.format_datetime(
            datetime.now(timezone.utc), usegmt=True
        )
        release_lines = [
            f"Origin: {origin}",
            f"Label: {label}",
            f"Suite: {suite}",
            f"Codename: {suite}",
            f"Date: {now_rfc2822}",
            f"Architectures: {' '.join(architectures)}",
            f"Components: {component}",
            "Description: CrossPaste Linux APT repository",
            "MD5Sum:",
        ]
        for rel_path, content in indexed_files:
            release_lines.append(
                f" {hashlib.md5(content).hexdigest()} {len(content):16d} {rel_path}"
            )
        release_lines.append("SHA1:")
        for rel_path, content in indexed_files:
            release_lines.append(
                f" {hashlib.sha1(content).hexdigest()} {len(content):16d} {rel_path}"
            )
        release_lines.append("SHA256:")
        for rel_path, content in indexed_files:
            release_lines.append(
                f" {hashlib.sha256(content).hexdigest()} {len(content):16d} {rel_path}"
            )

        release_path = dist_dir / "Release"
        release_path.write_text("\n".join(release_lines) + "\n", encoding="utf-8")

        if gpg_fpr is not None and gpg_env is not None:
            release_gpg = dist_dir / "Release.gpg"
            inrelease = dist_dir / "InRelease"
            subprocess.run(
                [
                    "gpg",
                    "--batch",
                    "--armor",
                    "--detach-sign",
                    "--digest-algo",
                    "SHA256",
                    "--local-user",
                    gpg_fpr,
                    "--output",
                    str(release_gpg),
                    str(release_path),
                ],
                env=gpg_env,
                check=True,
            )
            subprocess.run(
                [
                    "gpg",
                    "--batch",
                    "--clearsign",
                    "--digest-algo",
                    "SHA256",
                    "--local-user",
                    gpg_fpr,
                    "--output",
                    str(inrelease),
                    str(release_path),
                ],
                env=gpg_env,
                check=True,
            )
            # Immediately self-verify both detached and clearsigned Release metadata.
            subprocess.run(
                ["gpg", "--batch", "--verify", str(release_gpg), str(release_path)],
                env=gpg_env,
                check=True,
            )
            subprocess.run(
                ["gpg", "--batch", "--verify", str(inrelease)],
                env=gpg_env,
                check=True,
            )

        staging_dir.chmod(0o755)
        backup_dir: Path | None = None
        if output_target.exists():
            backup_dir = parent_resolved / f".{output_target.name}.backup-{os.getpid()}"
            if backup_dir.exists():
                shutil.rmtree(backup_dir)
            output_target.rename(backup_dir)
        try:
            staging_dir.rename(output_target)
            swapped = True
        except Exception:
            if backup_dir is not None and backup_dir.exists() and not output_target.exists():
                backup_dir.rename(output_target)
            raise
        if backup_dir is not None and backup_dir.exists():
            shutil.rmtree(backup_dir)
    finally:
        if not swapped and staging_dir.exists():
            shutil.rmtree(staging_dir, ignore_errors=True)
        if gnupghome_obj is not None:
            gnupghome_obj.cleanup()

    return output_dir


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Build a multi-arch GPG-signed APT repository from .deb packages."
    )
    parser.add_argument(
        "--deb-dir",
        type=Path,
        help="Directory containing crosspaste_*.deb files to publish.",
    )
    parser.add_argument(
        "--deb",
        type=Path,
        action="append",
        default=[],
        help="Explicit .deb package path (repeatable).",
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        required=True,
        help="Destination APT repository directory (e.g. site/debian).",
    )
    parser.add_argument("--suite", default="stable")
    parser.add_argument("--component", default="main")
    parser.add_argument("--origin", default="CrossPaste")
    parser.add_argument("--label", default="CrossPaste")
    parser.add_argument(
        "--signing-key-env",
        default="APT_SIGNING_KEY",
        help="Environment variable holding ASCII-armored GPG secret key (default: APT_SIGNING_KEY).",
    )
    parser.add_argument(
        "--no-sign",
        action="store_true",
        help="Skip GPG signing (unsigned metadata only; for offline layout tests).",
    )
    args = parser.parse_args(argv)

    deb_paths: list[Path] = list(args.deb)
    if args.deb_dir is not None:
        if not args.deb_dir.is_dir():
            print(f"error: --deb-dir does not exist: {args.deb_dir}", file=sys.stderr)
            return 1
        deb_paths.extend(sorted(args.deb_dir.glob("crosspaste_*.deb")))

    if not deb_paths:
        print("error: no .deb packages found to publish", file=sys.stderr)
        return 1

    signing_key: str | None = None
    if not args.no_sign:
        signing_key = os.environ.get(args.signing_key_env, "").strip()
        if not signing_key:
            print(
                f"error: {args.signing_key_env} is not set (pass --no-sign to generate unsigned metadata)",
                file=sys.stderr,
            )
            return 1

    build_apt_repo(
        deb_paths,
        args.output_dir,
        suite=args.suite,
        component=args.component,
        origin=args.origin,
        label=args.label,
        signing_key_armored=signing_key,
    )
    print(f"==> Built APT repository in {args.output_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
