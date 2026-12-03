#!/usr/bin/env python3
"""Cross-platform unit tests for CrossPaste macOS packaging, manifests, and Sparkle 2 appcast tooling."""

from __future__ import annotations

import base64
import json
import plistlib
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
MACOS_DIR = SCRIPT_DIR.parent
REPO_ROOT = MACOS_DIR.parent.parent

sys.path.insert(0, str(SCRIPT_DIR))
import generate_appcast as ga  # noqa: E402


class TestSparkleEd25519Vectors(unittest.TestCase):
    """Pin PureEdDSA (RFC 8032 Section 7.1) byte-for-byte compatibility with Sparkle 2."""

    def test_rfc8032_test_vector_1_empty_message(self) -> None:
        seed = bytes.fromhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
        expected_pub = bytes.fromhex(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        )
        expected_sig = bytes.fromhex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        )

        pub = ga.derive_public_key_bytes(seed)
        self.assertEqual(pub, expected_pub)

        with tempfile.TemporaryDirectory() as tmp:
            msg_file = Path(tmp) / "empty.bin"
            msg_file.write_bytes(b"")
            sig_b64 = ga.sign_file_ed25519(msg_file, seed)
            self.assertEqual(base64.b64decode(sig_b64), expected_sig)
            self.assertTrue(ga.verify_file_ed25519(msg_file, pub, sig_b64))

    def test_rfc8032_test_vector_2_single_byte(self) -> None:
        seed = bytes.fromhex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
        expected_pub = bytes.fromhex(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        )
        expected_sig = bytes.fromhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
        )

        pub = ga.derive_public_key_bytes(seed)
        self.assertEqual(pub, expected_pub)

        with tempfile.TemporaryDirectory() as tmp:
            msg_file = Path(tmp) / "one.bin"
            msg_file.write_bytes(b"\x72")
            sig_b64 = ga.sign_file_ed25519(msg_file, seed)
            self.assertEqual(base64.b64decode(sig_b64), expected_sig)
            self.assertTrue(ga.verify_file_ed25519(msg_file, pub, sig_b64))

    def test_parse_key_formats_and_mismatch_rejection(self) -> None:
        seed = bytes.fromhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
        pub = ga.derive_public_key_bytes(seed)

        # 32-byte Sparkle seed Base64
        self.assertEqual(ga.parse_private_key_seed(base64.b64encode(seed).decode("ascii")), seed)
        # 64-byte expanded seed||pub Base64
        self.assertEqual(
            ga.parse_private_key_seed(base64.b64encode(seed + pub).decode("ascii")), seed
        )
        # PKCS#8 PEM
        pem = ga._der_to_pem(ga.ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY").decode("ascii")
        self.assertEqual(ga.parse_private_key_seed(pem), seed)

        # Corrupted embedded public key in 64-byte form must fail
        bad_pub = bytes([pub[0] ^ 0xFF]) + pub[1:]
        with self.assertRaises(ValueError):
            ga.parse_private_key_seed(base64.b64encode(seed + bad_pub).decode("ascii"))


class TestMacosAppcastCLI(unittest.TestCase):
    def test_universal_generate_and_verify_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            priv = tmp / "sparkle-private.key"
            pub = tmp / "sparkle-public.key"
            self.assertEqual(
                ga.main(["keygen", "--private-out", str(priv), "--public-out", str(pub)]), 0
            )

            zip_path = tmp / "CrossPaste-3.0.0-macos-universal.zip"
            dmg_path = tmp / "CrossPaste-3.0.0-macos-universal.dmg"
            zip_path.write_bytes(b"PK\x03\x04universal-sparkle-archive-payload")
            dmg_path.write_bytes(b"koly-dmg-installer-payload")

            appcast = tmp / "appcast-macos.xml"
            legacy_dir = tmp / "legacy"
            meta = tmp / "metadata.properties"
            dj = tmp / "desktop.json"
            checksum = tmp / "checksum.txt"

            rc = ga.main(
                [
                    "generate",
                    "--version",
                    "3.0.0",
                    "--revision",
                    "42",
                    "--cargo-toml",
                    str(REPO_ROOT / "Cargo.toml"),
                    "--base-url",
                    "https://oss.crosspaste.com/3.0.0.42",
                    "--archive",
                    str(zip_path),
                    "--checksum-extra",
                    str(dmg_path),
                    "--private-key",
                    str(priv),
                    "--output",
                    str(appcast),
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--metadata-out",
                    str(meta),
                    "--desktop-json-out",
                    str(dj),
                    "--checksum-out",
                    str(checksum),
                ]
            )
            self.assertEqual(rc, 0)

            # Universal item must NOT carry arm64 hardwareRequirements.
            xml_text = appcast.read_text(encoding="utf-8")
            self.assertNotIn("hardwareRequirements", xml_text)
            self.assertIn("3.0.0.42", xml_text)
            self.assertIn("https://oss.crosspaste.com/3.0.0.42/CrossPaste-3.0.0-macos-universal.zip", xml_text)

            # Both legacy Conveyor RSS migration feeds must exist and point at the universal ZIP.
            self.assertTrue((legacy_dir / "appcast-aarch64.rss").is_file())
            self.assertTrue((legacy_dir / "appcast-amd64.rss").is_file())

            # Metadata matches crosspaste-ui-core contract.
            self.assertEqual(meta.read_text(encoding="utf-8"), "app.version = 3.0.0\napp.revision = 42\n")
            self.assertEqual(
                json.loads(dj.read_text(encoding="utf-8")), {"version": "3.0.0", "revision": "42"}
            )

            # Full verification passes.
            rc_ver = ga.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast),
                    "--public-key",
                    str(pub),
                    "--artifacts-dir",
                    str(tmp),
                    "--version",
                    "3.0.0",
                    "--full-version",
                    "3.0.0.42",
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--metadata",
                    str(meta),
                    "--desktop-json",
                    str(dj),
                    "--checksum",
                    str(checksum),
                ]
            )
            self.assertEqual(rc_ver, 0)

            # Tampering with a single byte must fail verification.
            zip_path.write_bytes(b"PK\x03\x04universal-sparkle-archive-payloaX")
            rc_tamper = ga.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast),
                    "--public-key",
                    str(pub),
                    "--artifacts-dir",
                    str(tmp),
                ]
            )
            self.assertNotEqual(rc_tamper, 0)

    def test_split_arch_ordering_and_hardware_requirements(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            priv = tmp / "priv.key"
            pub = tmp / "pub.key"
            legacy_priv = tmp / "legacy-priv.key"
            legacy_pub = tmp / "legacy-pub.key"
            ga.main(["keygen", "--private-out", str(priv), "--public-out", str(pub)])
            ga.main(["keygen", "--private-out", str(legacy_priv), "--public-out", str(legacy_pub)])

            arm_zip = tmp / "CrossPaste-3.0.0-macos-arm64.zip"
            x64_zip = tmp / "CrossPaste-3.0.0-macos-x86_64.zip"
            arm_zip.write_bytes(b"arm64-binary-zip")
            x64_zip.write_bytes(b"x86_64-binary-zip")

            appcast = tmp / "appcast-macos.xml"
            legacy_dir = tmp / "legacy"

            # Deliberately pass x86_64 first; generator must emit arm64 before x86_64.
            rc = ga.main(
                [
                    "generate",
                    "--version",
                    "3.0.0",
                    "--full-version",
                    "3.0.0.7",
                    "--base-url",
                    "https://oss.crosspaste.com/3.0.0.7",
                    "--archive",
                    str(x64_zip),
                    "--archive",
                    str(arm_zip),
                    "--private-key",
                    str(priv),
                    "--output",
                    str(appcast),
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--legacy-private-key",
                    str(legacy_priv),
                ]
            )
            self.assertEqual(rc, 0)

            root = ET.parse(appcast).getroot()
            items = root.findall("./channel/item")
            self.assertEqual(len(items), 2)
            first_url = items[0].find("enclosure").attrib["url"]
            second_url = items[1].find("enclosure").attrib["url"]
            self.assertTrue(first_url.endswith("arm64.zip"))
            self.assertTrue(second_url.endswith("x86_64.zip"))
            self.assertEqual(items[0].find(f"{{{ga.SPARKLE_NS}}}hardwareRequirements").text, "arm64")
            self.assertIsNone(items[1].find(f"{{{ga.SPARKLE_NS}}}hardwareRequirements"))

            # Verify primary appcast with primary pubkey and legacy RSS feeds with legacy pubkey.
            rc_ver = ga.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast),
                    "--public-key",
                    str(pub),
                    "--artifacts-dir",
                    str(tmp),
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--legacy-public-key",
                    str(legacy_pub),
                ]
            )
            self.assertEqual(rc_ver, 0)

            # Wrong key for legacy RSS must fail.
            rc_bad_key = ga.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast),
                    "--public-key",
                    str(pub),
                    "--artifacts-dir",
                    str(tmp),
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--legacy-public-key",
                    str(pub),
                ]
            )
            self.assertNotEqual(rc_bad_key, 0)

    def test_rejects_mixed_universal_and_split_or_non_https(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            priv = tmp / "priv.key"
            pub = tmp / "pub.key"
            ga.main(["keygen", "--private-out", str(priv), "--public-out", str(pub)])

            uni = tmp / "CrossPaste-3.0.0-macos-universal.zip"
            arm = tmp / "CrossPaste-3.0.0-macos-arm64.zip"
            uni.write_bytes(b"uni")
            arm.write_bytes(b"arm")

            # Mixing universal + arm64 rejected
            self.assertNotEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--base-url",
                        "https://oss.crosspaste.com/3.0.0.1",
                        "--archive",
                        str(uni),
                        "--archive",
                        str(arm),
                        "--private-key",
                        str(priv),
                        "--output",
                        str(tmp / "out.xml"),
                    ]
                ),
                0,
            )

            # Plain HTTP rejected without --allow-http
            self.assertNotEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--base-url",
                        "http://example.com/3.0.0.1",
                        "--archive",
                        str(uni),
                        "--private-key",
                        str(priv),
                        "--output",
                        str(tmp / "out.xml"),
                    ]
                ),
                0,
            )

            # Version mismatch against Cargo.toml rejected
            self.assertNotEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "9.9.9",
                        "--revision",
                        "1",
                        "--cargo-toml",
                        str(REPO_ROOT / "Cargo.toml"),
                        "--base-url",
                        "https://oss.crosspaste.com/9.9.9.1",
                        "--archive",
                        str(uni),
                        "--private-key",
                        str(priv),
                        "--output",
                        str(tmp / "out.xml"),
                    ]
                ),
                0,
            )


class TestMacosBundleMetadataAndWorkflowPolicy(unittest.TestCase):
    def test_info_plist_matches_kotlin_continuity_and_sparkle_contract(self) -> None:
        plist_path = MACOS_DIR / "Resources" / "Info.plist"
        with plist_path.open("rb") as fh:
            data = plistlib.load(fh)

        ws_version = ga.read_workspace_version(REPO_ROOT / "Cargo.toml")
        self.assertEqual(data["CFBundleIdentifier"], "com.crosspaste.mac")
        self.assertEqual(data["CFBundleShortVersionString"], ws_version)
        self.assertTrue(data["CFBundleVersion"].startswith(f"{ws_version}."))
        self.assertEqual(data["LSMinimumSystemVersion"], "14.0")
        self.assertTrue(data["LSUIElement"])
        self.assertIn("_crosspasteService._tcp", data["NSBonjourServices"])
        self.assertEqual(data["SUFeedURL"], "https://oss.crosspaste.com/site/appcast-macos.xml")
        # Dev/git Info.plist keeps SUPublicEDKey empty so dev builds bypass Sparkle cleanly.
        self.assertEqual(data["SUPublicEDKey"], "")

        schemes = [s for entry in data["CFBundleURLTypes"] for s in entry["CFBundleURLSchemes"]]
        self.assertIn("crosspaste", schemes)

    def test_entitlements_plist_is_valid_and_hardened(self) -> None:
        ent_path = MACOS_DIR / "packaging" / "CrossPaste.entitlements"
        with ent_path.open("rb") as fh:
            data = plistlib.load(fh)
        self.assertIsInstance(data, dict)
        self.assertNotIn("com.apple.security.cs.allow-jit", data)
        self.assertNotIn("com.apple.security.cs.disable-library-validation", data)

    def test_macos_release_workflow_is_manual_dispatch_only(self) -> None:
        wf_path = REPO_ROOT / ".github" / "workflows" / "macos-release.yml"
        if not wf_path.is_file():
            self.fail(f"Expected macOS release workflow at {wf_path}")
        text = wf_path.read_text(encoding="utf-8")
        # Per CLAUDE.md, macOS runners must never run automatically on push/pull_request.
        self.assertIn("workflow_dispatch:", text)
        on_section = text.split("\njobs:", 1)[0]
        self.assertNotRegex(on_section, r"(?m)^\s*(push|pull_request):")


if __name__ == "__main__":
    unittest.main()
