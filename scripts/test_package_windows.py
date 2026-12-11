"""Windows packaging regression tests."""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


@unittest.skipUnless(sys.platform == "win32" and shutil.which("cargo") and
                     shutil.which("powershell"), "Requires Windows PowerShell and Cargo")
class WindowsPackagingTests(unittest.TestCase):
    def test_version_bump_syncs_lockfile_before_release_build(self):
        script = Path(__file__).with_name("package-windows.ps1").resolve()
        with tempfile.TemporaryDirectory(prefix="turbocull-windows-package-") as directory:
            root = Path(directory)
            (root / "src").mkdir()
            (root / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")
            vcpkg = root / "vcpkg"
            vcpkg.mkdir()
            manifest = root / "Cargo.toml"
            contents = ('[package]\nname = "turbocull_egui"\nversion = "{}"\n'
                        '[[bin]]\nname = "turbocull"\npath = "src/main.rs"\n')
            manifest.write_text(contents.format("0.1.0"), encoding="utf-8")
            subprocess.run(["cargo", "generate-lockfile"], cwd=root, check=True)
            manifest.write_text(contents.format("1.0.0-alpha.1"), encoding="utf-8")

            env = dict(os.environ, CARGO_TARGET_DIR=str(root / "target"),
                       CARGO_BUILD_TARGET="x86_64-pc-windows-msvc")
            result = subprocess.run(
                ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                 str(script), "-Vcpkg", str(vcpkg)],
                cwd=root, env=env, capture_output=True, text=True, timeout=120,
            )
            # Stop after the release build without any native packaging fixtures.
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("vcpkg triplet 'installed\\x64-windows' not found", result.stderr)
            self.assertTrue((root / "target" / "x86_64-pc-windows-msvc" / "release" /
                             "turbocull.exe").is_file())
            self.assertIn('version = "1.0.0-alpha.1"',
                          (root / "Cargo.lock").read_text(encoding="utf-8"))
