"""Offline packaging regressions. Run with python scripts/test_package_windows.py."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile


VERSION = "1.2.3-rc.1"


def pe(file_version=VERSION, product_version=VERSION, machine=0x8664):
    """Minimal PE headers and a resource tree, without executable code."""
    def block(name, value="", children=b""):
        key = (name + "\0").encode("utf-16-le")
        text = (value + "\0").encode("utf-16-le") if value else b""
        body = key + bytes(-(6 + len(key)) % 4) + text + children
        return struct.pack("<HHH", 6 + len(body), len(text) // 2, 1) + body

    fields = block("FileVersion", file_version)
    fields += bytes(-len(fields) % 4) + block("ProductVersion", product_version)
    table = block("040904b0", children=fields)
    info = block("VS_VERSION_INFO", children=block("StringFileInfo", children=table))
    image = bytearray(1024)
    image[:2] = b"MZ"
    struct.pack_into("<I", image, 60, 128)
    struct.pack_into("<4sHH12xHHH", image, 128, b"PE\0\0", machine, 1, 240, 2, 0x20b)
    struct.pack_into("<III", image, 152 + 108, 16, 0, 0)
    struct.pack_into("<II", image, 152 + 128, 0x1000, 512)
    struct.pack_into("<III", image, 152 + 240 + 12, 0x1000, 512, 512)
    for offset, name, target in [(0, 16, 0x80000018), (24, 1, 0x80000030), (48, 1033, 72)]:
        struct.pack_into("<HII", image, 512 + offset + 14, 1, name, target)
    struct.pack_into("<II", image, 512 + 72, 0x1080, len(info))
    image[640:640 + len(info)] = info
    return image


class PackageTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = self.root = Path(temp.name)
        self.script = root / "scripts/package-windows.py"
        self.script.parent.mkdir()
        shutil.copyfile(Path(__file__).with_name(self.script.name), self.script)
        self.output = root / f"Plico-{VERSION}-windows-x64.zip"
        self.sidecar = self.output.with_suffix(".zip.sha256")
        self.exe = root / "target/x86_64-pc-windows-msvc/release/plico.exe"
        self.exe.parent.mkdir(parents=True)
        for name in ("plico.exe", "plico-askpass.exe", "plico-editor.exe"):
            self.exe.with_name(name).write_bytes(pe())
        (root / "docs/releases").mkdir(parents=True)
        for name in ("LICENSE", "NOTICE", "docs/WINDOWS-PREVIEW.txt", "docs/THIRD-PARTY.txt", "docs/LICENSING.md"):
            (root / name).write_bytes(b"fixture")
        (root / "assets/crate-licenses").mkdir(parents=True)
        (root / "assets/crate-licenses/index.json").write_bytes(b'{"format":1,"packages":[]}')
        (root / "Cargo.lock").write_bytes(b"package = []")

    def package(self, *args, tag=""):
        pkg = dict(name="plico", version=VERSION, manifest_path=str(self.root / "Cargo.toml"),
                   license="Apache-2.0", repository=None)
        responses = [json.dumps({"packages": [pkg]}), "fixture-commit"]
        with (patch("subprocess.check_output", side_effect=responses),
              patch.object(sys, "argv", [str(self.script), str(self.output), *args]),
              patch.dict(os.environ, IS_TAG=str(bool(tag)).lower(), RELEASE_TAG=tag or "main"),
              contextlib.redirect_stdout(io.StringIO())):
            runpy.run_path(str(self.script))

    def test_pe_fields_and_helpers(self):
        for name, data, error in [("plico.exe", pe(file_version="old"), "FileVersion"),
                                  ("plico.exe", pe(product_version="old"), "ProductVersion"),
                                  ("plico.exe", b"MZ", "Invalid"),
                                  ("plico-askpass.exe", pe(machine=0x14c), "x64"),
                                  ("plico-editor.exe", pe(machine=0xaa64), "x64")]:
            with self.subTest(name=name, error=error):
                self.exe.with_name(name).write_bytes(data)
                with self.assertRaisesRegex(SystemExit, error):
                    self.package()
                self.assertFalse(self.output.exists() or self.sidecar.exists())
                self.exe.with_name(name).write_bytes(pe())

    def test_release_checks(self):
        with self.assertRaisesRegex(SystemExit, "Missing release notes"):
            self.package("--release")
        with self.assertRaisesRegex(SystemExit, "Missing release notes"):
            self.package(tag="v" + VERSION)
        with self.assertRaisesRegex(SystemExit, "Tag must match"):
            self.package(tag="v1.0.0")
        (self.root / f"docs/releases/v{VERSION}.md").write_bytes(b"release")
        self.package(tag="v" + VERSION)
        with zipfile.ZipFile(self.output) as archive:
            self.assertEqual(archive.read(f"Plico-{VERSION}/RELEASE-NOTES.md"), b"release")

    def test_untagged_development_build(self):
        self.package()
        with zipfile.ZipFile(self.output) as archive:
            self.assertNotIn(f"Plico-{VERSION}/RELEASE-NOTES.md", archive.namelist())
        digest = hashlib.sha256(self.output.read_bytes()).hexdigest()
        self.assertEqual(self.sidecar.read_text(encoding="utf-8"), f"{digest}  {self.output.name}\n")

    def test_existing_outputs(self):
        for existing, other in [(self.output, self.sidecar), (self.sidecar, self.output)]:
            existing.write_bytes(b"keep")
            with self.assertRaisesRegex(SystemExit, "Refusing to overwrite"):
                self.package()
            self.assertEqual(existing.read_bytes(), b"keep")
            self.assertFalse(other.exists())
            existing.unlink()


if __name__ == "__main__":
    unittest.main()
