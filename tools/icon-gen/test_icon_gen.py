#!/usr/bin/env python3
"""Unit tests for tools/icon-gen/generate.py and sync_material.py."""

from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path

TOOL_DIR = Path(__file__).resolve().parent


def _load_module(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, TOOL_DIR / filename)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


gen = _load_module("icon_generate", "generate.py")
sync = _load_module("icon_sync", "sync_material.py")


class IconGeneratorTests(unittest.TestCase):
    def test_material_negative_viewbox_normalization(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 -960 960 960">'
            '<path d="M240-240h480v-480H240v480Z"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("box", svg, "material/box.svg")
        self.assertEqual(icon.mode, "monochrome_fill")
        self.assertEqual(icon.path_data, "M6 18 H18 V6 H6 V18 Z")

    def test_non_square_viewbox_centers_preserving_aspect_ratio(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 24">'
            '<path d="M0 0 H12 V24 H0 Z"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("tall", svg, "custom/tall.svg")
        self.assertEqual(icon.path_data, "M6 0 H18 V24 H6 Z")

    def test_compact_arc_flags_without_spaces(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" '
            'fill="none" stroke="currentColor" stroke-width="2">'
            '<path d="M9 9a3 3 0 015.5 1"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("arc", svg, "custom/arc.svg")
        self.assertEqual(icon.mode, "monochrome_stroke")
        self.assertEqual(icon.stroke_width, 2.0)
        self.assertEqual(icon.path_data, "M9 9 A3 3 0 0 1 14.5 10")

    def test_basic_shapes_converted_to_paths(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" '
            'fill="none" stroke="currentColor" stroke-width="2">'
            '<circle cx="12" cy="12" r="10"/>'
            '<line x1="12" y1="8" x2="12" y2="16"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("combo", svg, "custom/combo.svg")
        self.assertEqual(icon.mode, "monochrome_stroke")
        self.assertIn("A10 10 0 1 0 22 12", icon.path_data or "")
        self.assertIn("M12 8 L12 16", icon.path_data or "")

    def test_manifest_and_generated_outputs_are_in_sync(self) -> None:
        self.assertEqual(sync.main(["--verify"]), 0)
        self.assertEqual(gen.main(["--check"]), 0)


if __name__ == "__main__":
    unittest.main()
