#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Every copy of rust/ that a harness builds in goes through one helper
(tools/optional_dependencies.py), so the public manifests remain byte-identical."""
import ast
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import optional_dependencies  # noqa: E402

# These copy a check.py snapshot or a helper's copy, whose manifests are already
# kept and sealed. The bytes they copy must not change.
SNAPSHOT = {
    'rust/app_policy_gate.py', 'rust/chapter_layout_gate.py', 'rust/css_gate.py', 'rust/font_layout_gate.py',
    'rust/ft_font_gate.py', 'rust/hyphenator_gate.py', 'rust/image_probe_gate.py', 'rust/inflate_gate.py',
    'rust/jpeg_decoder_gate.py', 'rust/package_parsers_gate.py', 'rust/page_renderer_gate.py',
    'rust/png_decoder_gate.py', 'rust/tests/epub_admission/recipe.py', 'rust/tests/reader_atlas/gate.py',
    'rust/tests/reader_navigation/gate.py', 'rust/tests/xml_input/suite.py', 'rust/tests/xml_session/producer/gate.py',
    'rust/xml_session_gate.py', 'rust/zip_container_gate.py', 'rust/zip_window_gate.py',
    'tests/reader_startup_test.py', 'rust/tests/reader_action_storage/check.py', 'tests/salamander_board_leaves_test.py',
    'tests/salamander_board_wifi_station.py',
}
# Private harnesses configure the verified overlay in their own scratch copies.
HUB = {'tools/hub-desk-stack.py', 'tools/hub-go-controls.py', 'tools/hub-journal-controls.py',
       'tools/hub-record-controls.py', 'tools/hub-enrollment-controls.py', 'tests/fat_sector_harness_test.py'}
# Copy a directory that is not rust/: the toolchain's, or a preview world.
OTHER = {'tests/preview_reader_font_test.py', 'tests/toolchain_share_test.py', 'tools/hub-feedback-controls.py', 'tools/hub-return-controls.py'}
HELPERS = {'copy_rust', 'copy_workspace'}
# The helpers' own copies.
OWN = {'tools/optional_dependencies.py', 'rust/tests/inflate/run_support.py'}
HARNESSES = {
    'rust/check.py', 'rust/tests/epub_admission/recipe.py', 'rust/tests/phased_reader/native.py',
    'rust/tests/reader_navigation/gate.py', 'rust/tests/runner_test.py',
    'tests/activity_reporting_test.py', 'tests/app_store_test.py', 'tests/dev_put_test.py',
    'tests/dev_sd_maint_test.py',
    'tests/dev_usb_live_capture_test.py',
    'tests/frozen_raster_test.py', 'tests/large_epub_corpus_test.py', 'tests/reader_startup_test.py',
    'tests/preview_reader_inline_ascent_test.py',
    'tests/preview_reader_small_caps_test.py', 'tests/producer_fill_policy_test.py', 'tests/record_save_cancel_test.py',
    'tests/slot_vectors_test.py', 'tests/stats_sync_test.py',
    'tests/rust_app_build_test.py', 'tests/reading_state_fat_test.py',
    'tests/wifi_multi_store_test.py',
    'tools/rust_preview.py', 'tools/hub-suite2-loopback.py', 'tools/hub-merkle-loopback.py',
    'tools/hub-state-controls.py',
}


def tree_names(module):
    """Names bound, anywhere in the file, to a Rust tree: a path that ends in
    `rust`, a parameter or a copy of one."""
    nodes = list(ast.walk(module))
    assigned = [(node.targets, node.value) for node in nodes if isinstance(node, ast.Assign)]
    copied = [node.args for node in nodes if isinstance(node, ast.Call) and len(node.args) > 1
              and called(node) in {'copytree', *HELPERS} and isinstance(node.args[1], ast.Name)]
    functions = {node.name: [argument.arg for argument in node.args.args] for node in nodes
                 if isinstance(node, ast.FunctionDef)}
    handed = [(functions[node.func.id], node.args) for node in nodes
              if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id in functions]
    names = {'source_root'}
    while True:
        found = set(names)
        for targets, value in assigned:
            if is_tree(value, names):
                found |= {target.id for target in targets if isinstance(target, ast.Name)}
        found |= {args[1].id for args in copied if is_tree(args[0], names)}
        # A function handed a tree: its parameter is one.
        for parameters, values in handed:
            found |= {name for name, value in zip(parameters, values) if is_tree(value, names)}
        if found == names:
            return names
        names = found


def is_tree(node, names):
    if isinstance(node, ast.Name):
        return node.id in names
    if isinstance(node, ast.Call):
        if isinstance(node.func, ast.Attribute) and node.func.attr in ('resolve', 'absolute'):
            return is_tree(node.func.value, names)
        return called(node) in ('Path', 'str') and any(is_tree(value, names) for value in node.args)
    if isinstance(node, ast.IfExp):
        return is_tree(node.body, names) or is_tree(node.orelse, names)
    return isinstance(node, ast.BinOp) and isinstance(node.op, ast.Div) and isinstance(node.right, ast.Constant) \
        and isinstance(node.right.value, str) and Path(node.right.value).name == 'rust'


def called(node):
    return node.func.attr if isinstance(node.func, ast.Attribute) else getattr(node.func, 'id', None)


def copies(text):
    """(raw copies of a Rust tree, uses of the helpers) in one file."""
    if not any(name in text for name in ('copytree', *HELPERS)):
        return [], []
    module = ast.parse(text)
    names = tree_names(module)
    calls = [node for node in ast.walk(module) if isinstance(node, ast.Call)]
    # A parameter that nothing here hands over may hold a tree of another file's.
    handed = {node.func.id for node in calls if isinstance(node.func, ast.Name)}
    names |= {argument.arg for node in ast.walk(module) if isinstance(node, ast.FunctionDef)
              and node.name not in handed for argument in node.args.args}
    raw = [node.lineno for node in calls if called(node) == 'copytree' and node.args and is_tree(node.args[0], names)]
    return raw, [node.lineno for node in calls if called(node) in HELPERS]


class RustCopies(unittest.TestCase):
    def test_every_harness_that_copies_rust_uses_the_helper(self):
        raw, helped = {}, set()
        for folder in ('rust', 'tests', 'tools', 'installer'):
            for path in (ROOT / folder).rglob('*.py'):
                name = path.relative_to(ROOT).as_posix()
                if 'target' in path.parts or name in OWN or name == 'tests/rust_copy_test.py':
                    continue
                lines, uses = copies(path.read_text())
                if lines:
                    raw[name] = lines
                if uses:
                    helped.add(name)
        self.assertEqual({name: raw[name] for name in set(raw) - SNAPSHOT - HUB - OTHER}, {},
                         'copy rust/ with optional_dependencies.copy_rust')
        self.assertEqual((SNAPSHOT | HUB | OTHER) - set(raw), set(), 'no longer copies a Rust tree')
        self.assertEqual(helped, HARNESSES)

    def test_a_snapshot_copy_never_names_the_live_tree(self):
        for name in sorted(SNAPSHOT):
            for node in ast.walk(ast.parse((ROOT / name).read_text())):
                if isinstance(node, ast.Call) and called(node) == 'copytree':
                    with self.subTest(name=name, line=node.lineno):
                        self.assertNotRegex(ast.unparse(node.args[0]), r"^(?:\w+\.)?ROOT / ['\"]rust['\"]$")

    def test_a_forgotten_copy_is_found(self):
        for text in ("shutil.copytree(ROOT / 'rust', there)", "copytree(str(ROOT / 'rust'), there)",
                     "tree = Path(x) / 'rust'\nshutil.copytree(tree, there)",
                     "def stage(tree):\n    shutil.copytree(tree, there)\nstage(root / 'rust')",
                     "def check(tree):\n    shutil.copytree(tree, there)"):
            with self.subTest(text=text):
                self.assertEqual(len(copies(text)[0]), 1)
        self.assertEqual(copies("shutil.copytree(directory / 'card', there)\nsupport.copy_rust(ROOT / 'rust', there)"),
                         ([], [2]))

    def test_a_copy_never_rewrites_dependencies_to_point_back_at_the_live_tree(self):
        with tempfile.TemporaryDirectory(dir=ROOT / '.build') as directory:
            live = Path(directory) / 'checkout/rust'
            (live / 'crate').mkdir(parents=True)
            (live / 'crate/Cargo.toml').write_text('near = { path = "../near", optional = true }\n'
                                                   'far = { path = "../../../far", optional = true }\n')
            (live / 'crate/target').mkdir()
            copy = Path(directory) / 'deep/er/rust'
            optional_dependencies.copy_rust(live, copy)
            self.assertEqual((copy / 'crate/Cargo.toml').read_bytes(), (live / 'crate/Cargo.toml').read_bytes())
            self.assertFalse((copy / 'crate/target').exists())


if __name__ == '__main__':
    unittest.main()
