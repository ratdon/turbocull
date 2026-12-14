"""Run with python3 -m unittest discover -s scripts -p 'test_package*.py'."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import package_notices as notices
import package_native as native
import package_unix as pack


class PackagingTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="turbocull-package-test-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()

    def file(self, name, content="test text"):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        return path

    def record(self, name="libheif.so.1"):
        library = self.file(name)
        return library, {"path": str(library), "version": "1.23.7", "license": "LGPL-3.0-only",
                         "reviewed": True, "role": "heif", "source_url": "https://example.org/src",
                         "source_archive": str(self.file("source.tar.gz")),
                         "build_instructions": "Build shared; replace lib/" + name,
                         "notices": [str(self.file("COPYING", "LGPL test fixture notice"))]}

    def manifest(self, items):
        return self.file("native.json", json.dumps({"schema": 1, "libraries": items}))

    def test_licence_expressions_select_permissive_alternative(self):
        for expression in ("MIT", "Apache-2.0 OR GPL-2.0-only",
                           "(MIT OR Apache-2.0) AND Unicode-3.0",
                           "Apache-2.0 WITH LLVM-exception"):
            self.assertTrue(notices.allowed_expression(expression, notices.PERMISSIVE))
        for expression in ("GPL-3.0-only", "MIT AND AGPL-3.0-only", "Unknown-1.0"):
            self.assertFalse(notices.allowed_expression(expression, notices.PERMISSIVE))
        for expression in ("", "MIT OR", "(MIT", "MIT WITH", "MIT Apache-2.0"):
            with self.assertRaises(ValueError):
                notices.allowed_expression(expression, notices.PERMISSIVE)

    def test_native_manifest_requires_review_notices_and_lgpl_source(self):
        library, item = self.record()
        self.assertEqual(set(notices.read_manifest(self.manifest([item]))), {library})
        for key in ("reviewed", "notices", "source_archive", "build_instructions"):
            bad = dict(item)
            bad.pop(key)
            with self.subTest(key=key), self.assertRaises((ValueError, KeyError)):
                notices.read_manifest(self.manifest([bad]))
        for license_name in ("GPL-3.0-only", "MIT AND GPL-2.0-only"):
            with self.assertRaises(ValueError):
                notices.read_manifest(self.manifest([dict(item, license=license_name)]))
        with self.assertRaises(ValueError):
            notices.read_manifest(self.manifest([dict(item, notices=[str(self.file("photo.jpg"))])]))
        with self.assertRaisesRegex(ValueError, "Unsafe library filename"):
            notices.read_manifest(self.manifest([dict(item, path=str(self.file("bad name.so")))]))

    def test_native_notices_name_libraries_and_keep_distinct_texts(self):
        library, item = self.record("libheif.1.23.5.dylib")
        other = self.file("libheif.so.1.23.5")
        jpeg = self.file("libturbojpeg.so.0")
        unsafe_version = self.file("libsafe.so.1")
        reserved = self.file("TurboCull.so")
        first = self.file("first/COPYING", "first JPEG notice")
        second = self.file("second/COPYING", "second JPEG notice")
        records = notices.read_manifest(self.manifest([
            item,
            dict(item, path=str(other), role="library"),
            dict(item, path=str(jpeg), role="library", version="3.2.1",
                 license="IJG AND BSD-3-Clause AND BSD-2-Clause AND Zlib AND libpng-2.0",
                 notices=[str(first), str(second)]),
            dict(item, path=str(unsafe_version), role="library", version="2/../outside",
                 license="MIT", notices=[str(first)]),
            dict(item, path=str(reserved), role="library", version="LICENSE-MIT",
                 license="MIT", notices=[str(second)]),
        ]))
        stage = self.root / "stage"
        stage.mkdir()
        (stage / "LICENSES").mkdir()
        (stage / "LICENSES" / "TurboCull-LICENSE-MIT.txt").write_text("TurboCull licence")
        report = notices.native_notices(records, stage)
        expected = {
            "libheif-1.23.7.txt": "LGPL test fixture notice",
            "libheif-1.23.7-2.txt": "LGPL test fixture notice",
            "libturbojpeg-3.2.1-COPYING.txt": "first JPEG notice",
            "libturbojpeg-3.2.1-COPYING-2.txt": "second JPEG notice",
            "libsafe-2_.._outside.txt": "first JPEG notice",
            "TurboCull-LICENSE-MIT-2.txt": "second JPEG notice",
        }
        for name, text in expected.items():
            self.assertEqual((stage / "LICENSES" / name).read_text(), text)
            self.assertIn(f"LICENSES/{name}", report)
        self.assertEqual((stage / "LICENSES" / "TurboCull-LICENSE-MIT.txt").read_text(),
                         "TurboCull licence")
        self.assertIn(library.name, report)
        self.assertIn(other.name, report)
        self.assertIn(jpeg.name, report)

    def test_linux_ldd_parser_and_missing_dependency(self):
        output = ("\tlinux-vdso.so.1 (0x123)\n"
                  "\tlibturbojpeg.so.0 => /tmp/path with space/libturbojpeg.so.0 (0x456)\n"
                  "\t/lib64/ld-linux-x86-64.so.2 (0x789)\n")
        with patch.object(pack, "run", return_value=output):
            self.assertEqual(pack.references(Path("/app"), "linux"), [
                ("libturbojpeg.so.0", "/tmp/path with space/libturbojpeg.so.0"),
                ("ld-linux-x86-64.so.2", "/lib64/ld-linux-x86-64.so.2")])
        with patch.object(pack, "run", return_value="libjpeg.so => not found"):
            with self.assertRaisesRegex(ValueError, "Unresolved"):
                pack.references(Path("/app"), "linux")

    def test_graph_follows_transitive_dependencies_and_soname_aliases(self):
        executable = self.file("app")
        library, item = self.record()
        decoder = self.file("libde265.so.0.1")
        records = {library: item, decoder: dict(item, role="library", path=str(decoder))}
        refs = {executable: [("libheif.so.1", str(library))],
                library: [("libde265.so.0", str(decoder))],
                decoder: [("libc.so.6", "/lib/libc.so.6")]}
        with patch.object(pack, "references", side_effect=lambda path, _, env=None: refs[path]):
            graph, aliases = pack.dependency_graph(executable, records, "linux")
            self.assertEqual(graph[library], [("libde265.so.0", decoder)])
            self.assertEqual(aliases["libde265.so.0"], decoder)
            with self.assertRaisesRegex(ValueError, "Missing reviewed"):
                pack.dependency_graph(executable, {library: item}, "linux")
        encoder = self.file("libx265.so.1")
        with self.assertRaisesRegex(ValueError, "GPL encoder"):
            pack.dependency_graph(executable, {encoder: item}, "linux")

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("cc") and shutil.which("patchelf"),
                         "Requires Linux cc and patchelf")
    def test_default_kit_ignores_host_library_override(self):
        reviewed = self.root / "reviewed"
        host = self.root / "host"
        reviewed.mkdir()
        host.mkdir()
        source = self.file("library.c",
                           "#include <unistd.h>\nint value(void) { return getpid() < 0 ? 0 : 1; }\n")
        for directory in (reviewed, host):
            subprocess.run(["cc", "-shared", "-fPIC", "-Wl,-soname,libexample.so",
                            str(source), "-o", str(directory / "libexample.so")], check=True)
        main = self.file("main.c", "int value(void); int main(void) { return value() != 1; }\n")
        executable = self.root / "app"
        subprocess.run(["cc", str(main), "-L" + str(reviewed), "-lexample",
                        "-Wl,-rpath," + str(reviewed), "-o", str(executable)], check=True)
        library = reviewed / "libexample.so"
        records = {library: {"path": str(library)}}
        stage = self.root / "stage"
        stage.mkdir()
        with patch.dict(os.environ, {"LD_LIBRARY_PATH": str(host)}):
            with self.assertRaisesRegex(ValueError, "Missing reviewed native record"):
                pack.dependency_graph(executable, records, "linux")
            loader_env = {key: value for key, value in os.environ.items()
                          if not key.startswith(("LD_", "DYLD_"))}
            destinations = pack.relocate(executable, records, stage, "linux", loader_env)
            resolved = pack.references(destinations[executable], "linux")
            self.assertEqual(Path(next(location for name, location in resolved
                                       if name == "libexample.so")).resolve(),
                             destinations[library].resolve())
            subprocess.run([str(destinations[executable])], check=True)

    def test_macos_rpath_requires_unique_reviewed_match(self):
        executable = self.file("app")
        library, item = self.record("libheif.1.dylib")
        with patch.object(pack, "references", return_value=["@rpath/libheif.1.dylib"]):
            graph, _ = pack.dependency_graph(executable, {library: item}, "macos")
            self.assertEqual(graph[executable], [("@rpath/libheif.1.dylib", library)])
        with patch.object(pack, "references", return_value=["@rpath/missing.dylib"]):
            with self.assertRaisesRegex(ValueError, "Unresolved"):
                pack.dependency_graph(executable, {library: item}, "macos")

    @unittest.skipUnless(os.name == "posix", "Requires Unix symlinks and paths")
    def test_linux_relocation_covers_binary_libraries_and_plugins(self):
        executable = self.file("app")
        library, item = self.record()
        plugin = self.file("libheif-libde265.so")
        records = {library: item, plugin: dict(item, role="plugin", path=str(plugin))}
        stage = self.root / "stage"
        stage.mkdir()
        with patch.object(pack, "references", return_value=[]), patch.object(pack, "run") as run:
            destinations = pack.relocate(executable, records, stage, "linux")
        self.assertEqual(run.call_count, 3)
        self.assertIn(("patchelf", "--force-rpath", "--set-rpath", "$ORIGIN/lib",
                       str(stage / "turbocull-bin")), [call.args for call in run.call_args_list])
        self.assertEqual(destinations[plugin], stage / "lib/heif-plugins" / plugin.name)
        self.assertTrue((stage / "lib" / plugin.name).is_symlink())
        pack.write_launcher(stage, records, destinations, "linux")
        launcher = (stage / "turbocull").read_text()
        self.assertIn('export TURBOCULL_LIBHEIF="$base/"lib/libheif.so.1', launcher)
        self.assertIn('export LIBHEIF_PLUGIN_PATH="$base/lib/heif-plugins"', launcher)
        self.assertNotIn("LD_LIBRARY_PATH", launcher)

    @unittest.skipUnless(sys.platform.startswith("linux"), "Requires a Linux terminal")
    def test_linux_launcher_installs_without_prompt_and_preserves_existing_entry(self):
        stage, env, run = self.linux_launcher_fixture()
        entry = self.root / "data/applications/turbocull.desktop"
        launched = run(None)
        self.assertNotIn("[y/N]", launched.stdout)
        content = entry.read_text()
        values = dict(line.split("=", 1) for line in content.splitlines() if "=" in line)
        self.assertEqual(values["Icon"].replace("\\\\", "\\"), str(stage / "turbocull.png"))
        self.assertEqual(values["Name"], "TurboCull")
        self.assertTrue((self.root / "launched").exists())
        if shutil.which("gio"):
            import time
            launched = self.root / "launched"
            before = len(launched.read_text().splitlines())
            subprocess.run(["gio", "launch", str(entry)], env=env, check=True,
                           capture_output=True, timeout=10)
            deadline = time.monotonic() + 10
            while len(launched.read_text().splitlines()) == before and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertEqual(len(launched.read_text().splitlines()), before + 1)

        entry.unlink()
        terminal_launch = run("")
        self.assertNotIn("[y/N]", terminal_launch.stdout)
        self.assertTrue(entry.exists())
        entry.write_text("existing entry")
        again = run(None)
        self.assertNotIn("Install", again.stdout)
        self.assertEqual(entry.read_text(), "existing entry")
        entry.unlink()
        entry.symlink_to(self.root / "missing-target")
        self.assertNotIn("Install", run(None).stdout)
        self.assertTrue(entry.is_symlink())
        entry.unlink()
        self.file("system/applications/turbocull.desktop", "system entry")
        self.assertNotIn("Install", run(None).stdout)
        self.assertFalse(entry.exists())

    @unittest.skipUnless(sys.platform.startswith("linux"), "Requires a Linux terminal")
    def test_linux_launcher_skips_cli_and_reports_install_failure(self):
        _, env, run = self.linux_launcher_fixture()
        entry = self.root / "data/applications/turbocull.desktop"
        for option in ("--version", "--check-settings", "--export-icon"):
            result = run(None, option)
            self.assertNotIn("desktop entry", result.stderr.lower())
            self.assertFalse(entry.exists())

        self.file("blocked-data", "not a directory")
        env["XDG_DATA_HOME"] = str(self.root / "blocked-data")
        before = len((self.root / "launched").read_text().splitlines())
        failure = run(None)
        self.assertIn("manually", failure.stderr.lower())
        self.assertFalse(entry.exists())
        self.assertEqual(len((self.root / "launched").read_text().splitlines()), before + 1)

    def linux_launcher_fixture(self):
        import pty

        stage = self.root / 'bundle $100 "quoted" `backtick` \\'
        stage.mkdir()
        binary = stage / "turbocull-bin"
        binary.write_text('#!/bin/sh\nprintf "launched\\n" >> "$TEST_LAUNCH_LOG"\n')
        binary.chmod(0o755)
        (stage / "turbocull.png").write_bytes(b"test icon")
        library, item = self.record()
        pack.write_launcher(stage, {library: item}, {library: stage / "lib/libheif.so.1"},
                            "linux")
        env = dict(os.environ, HOME=str(self.root), XDG_DATA_HOME=str(self.root / "data"),
                   XDG_DATA_DIRS=str(self.root / "system"), TEST_LAUNCH_LOG=str(self.root / "launched"))

        def run(answer, *args):
            if answer is None:
                return subprocess.run([str(stage / "turbocull"), *args], env=env, text=True,
                                      capture_output=True, check=True, timeout=10)
            master, slave = pty.openpty()
            try:
                process = subprocess.Popen([str(stage / "turbocull"), *args], env=env,
                                           stdin=slave, stdout=subprocess.PIPE,
                                           stderr=subprocess.PIPE, text=True)
                os.close(slave)
                slave = None
                os.write(master, answer.encode())
                try:
                    stdout, stderr = process.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.communicate()
                    raise
                self.assertEqual(process.returncode, 0, stderr)
                return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)
            finally:
                os.close(master)
                if slave is not None:
                    os.close(slave)

        return stage, env, run

    @unittest.skipUnless(sys.platform.startswith("linux"), "Requires Linux executable fixtures")
    def test_linux_icon_export_rejects_non_png_output(self):
        binary = self.file("bad-icon", "#!/bin/sh\nprintf invalid\n")
        binary.chmod(0o755)
        with self.assertRaisesRegex(ValueError, "Invalid exported application icon"):
            pack.write_linux_icon(binary, self.root)

    def test_relocation_audit_refuses_host_dependency(self):
        stage = self.root / "stage"
        relocated = self.root / "new location"
        relocated.mkdir()
        host = self.file("outside.so")
        paths = {Path("/original"): stage / "turbocull-bin"}
        with patch.object(pack, "references", return_value=[("outside.so", str(host))]):
            with self.assertRaisesRegex(ValueError, "escaped bundle"):
                pack.verify_relocation(paths, stage, relocated, "linux")
        with patch.object(pack, "references", return_value=["@rpath/outside.dylib"]):
            with self.assertRaisesRegex(ValueError, "Non-relocatable"):
                pack.verify_relocation(paths, stage, relocated, "macos")

    def metadata(self):
        source = self.file("crate/Cargo.toml", "")
        return {"target_directory": str(self.root / "target"), "packages": [
            {"id": "app", "name": "turbocull_egui", "version": "0.1.0",
             "source": None, "targets": []},
            {"id": "dep", "name": "example", "version": "1.0", "source": "registry",
             "license": "MIT OR GPL-2.0-only", "manifest_path": str(source), "targets": []},
            {"id": "build", "name": "build-only", "source": "registry", "targets": []}],
            "resolve": {"nodes": [
                {"id": "app", "deps": [{"pkg": "dep", "dep_kinds": [{"kind": None}]},
                                       {"pkg": "build", "dep_kinds": [{"kind": "build"}]}]},
                {"id": "dep", "deps": []}]}}

    def test_crate_notices_follow_runtime_edges_and_record_missing_text(self):
        metadata = self.metadata()
        metadata["packages"][1]["license"] = "MIT / Apache-2.0"
        notices.crate_notices(metadata, self.root)
        report = self.root / "THIRD-PARTY-NOTICES.txt"
        text = report.read_text()
        self.assertIn("example 1.0: MIT / Apache-2.0", text)
        self.assertIn("No licence text found", text)
        self.assertNotIn("build-only", text)

        override = self.file("reviewed-MIT.txt", "test licence")
        entry = {"example@1.0": {"reviewed": True, "source_url": "https://example.org/license",
                                "notices": [str(override)]}}
        notices.crate_notices(metadata, self.root, entry, self.root)
        text = report.read_text()
        self.assertIn("test licence", text)
        self.assertNotIn("No licence text found", text)

    def test_crate_source_named_copying_is_not_a_licence(self):
        metadata = self.metadata()
        self.file("crate/src/copying.rs", "source code, not a licence")
        notices.crate_notices(metadata, self.root)
        text = (self.root / "THIRD-PARTY-NOTICES.txt").read_text()
        self.assertIn("No licence text found", text)
        self.assertNotIn("source code, not a licence", text)

    def test_crate_notice_override_supplements_detected_text(self):
        metadata = self.metadata()
        self.file("crate/LICENSE", "detected licence")
        supplemental = self.file("reviewed.txt", "supplemental notice")
        entry = {"example@1.0": {"reviewed": True, "source_url": "https://example.org/license",
                                "notices": [str(supplemental)]}}
        notices.crate_notices(metadata, self.root, entry, self.root)
        text = (self.root / "THIRD-PARTY-NOTICES.txt").read_text()
        self.assertIn("detected licence", text)
        self.assertIn("supplemental notice", text)
        self.assertIn("https://example.org/license", text)
        for invalid in (dict(entry["example@1.0"], reviewed=False),
                        dict(entry["example@1.0"], notices=[])):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                notices.crate_notices(metadata, self.root, {"example@1.0": invalid}, self.root)

    def test_unresolved_crate_notice_keeps_missing_text_flag(self):
        metadata = self.metadata()
        entry = {"example@1.0": {
            "reviewed": True, "source_url": "https://example.org/revision",
            "unresolved": "Copyright attribution remains unresolved."}}
        notices.crate_notices(metadata, self.root, entry, self.root)
        text = (self.root / "THIRD-PARTY-NOTICES.txt").read_text()
        self.assertIn("https://example.org/revision", text)
        self.assertIn("Copyright attribution remains unresolved.", text)
        self.assertIn("No licence text found", text)
        entry["example@1.0"]["unresolved"] = " "
        with self.assertRaisesRegex(ValueError, "Missing crate notice"):
            notices.crate_notices(metadata, self.root, entry, self.root)

    def test_crate_notices_still_reject_incompatible_licences(self):
        metadata = self.metadata()
        metadata["packages"][1]["license"] = "GPL-2.0-only/AGPL-3.0-only"
        with self.assertRaisesRegex(ValueError, "Review Rust licence: example"):
            notices.crate_notices(metadata, self.root)

    def test_windows_clipboard_notice_requires_exact_crate_version(self):
        metadata = self.metadata()
        crate = metadata["packages"][1]
        crate.update(name="clipboard-win", version="5.4.1", license="BSL-1.0")
        report = self.root / "THIRD-PARTY-NOTICES.txt"
        defaults = notices.default_crate_notices()
        notices.crate_notices(metadata, self.root, defaults)
        text = report.read_text(encoding="utf-8")
        self.assertIn("clipboard-win/blob/3b27cf2", text)
        self.assertIn("Boost Software License - Version 1.0", text)
        self.assertNotIn("Unresolved attribution", text)
        crate["version"] = "5.4.2"
        notices.crate_notices(metadata, self.root, defaults)
        text = report.read_text(encoding="utf-8")
        self.assertIn("No licence text found", text)
        self.assertNotIn("Boost Software License - Version 1.0", text)

    def test_wayland_title_font_notice_is_included(self):
        metadata = self.metadata()
        metadata["packages"][1].update(name="sctk-adwaita", version="0.10.1", license="MIT")
        notices.crate_notices(metadata, self.root, notices.default_crate_notices())
        text = (self.root / "THIRD-PARTY-NOTICES.txt").read_text(encoding="utf-8")
        self.assertIn("Understanding Limited", text)
        self.assertIn("Jakub Steiner", text)
        self.assertIn("SIL OPEN FONT LICENSE Version 1.1", text)

    def test_cargo_about_report_identifies_fallbacks_without_local_paths(self):
        data = {"licenses": [
            {"id": "MIT", "text": "Copyright (c) <year> <copyright holders>",
             "source_path": None,
             "used_by": [{"crate": {"name": "example", "version": "1.0"}}]},
            {"id": "MIT", "text": "Copyright (c) <year> <copyright holders>",
             "source_path": "/private/LICENSE",
             "used_by": [{"crate": {"name": "placeholder", "version": "1.0"}}]},
            {"id": "Apache-2.0", "text": "licence text", "source_path": "/private/LICENSE",
             "used_by": [{"crate": {"name": "other", "version": "2.0"}}]}]}
        notices.cargo_about_notices(data, self.root)
        report = (self.root / "CARGO-ABOUT-NOTICES.txt").read_text()
        self.assertIn("example 1.0", report)
        self.assertIn("Fallback licence text; copyright/notice review required", report)
        self.assertIn("Placeholder copyright; notice review required", report)
        self.assertIn("other 2.0", report)
        self.assertIn("licence text", report)
        self.assertNotIn("/private/LICENSE", report)

    def test_embedded_font_notices_are_included_and_missing_files_flagged(self):
        metadata = self.metadata()
        metadata["packages"][1]["name"] = "epaint_default_fonts"
        self.file("crate/fonts/Hack-Regular.txt", "Hack notice")
        self.file("crate/fonts/emoji-icon-font-mit-license.txt", "Emoji notice")
        notices.crate_notices(metadata, self.root)
        report = (self.root / "THIRD-PARTY-NOTICES.txt").read_text()
        self.assertIn("Hack notice", report)
        self.assertIn("Emoji notice", report)
        self.assertIn("Missing bundled font notice: fonts/OFL.txt", report)

    def test_wrong_platform_fails_before_build(self):
        args = argparse.Namespace(platform="linux" if sys.platform == "darwin" else "macos")
        with self.assertRaisesRegex(ValueError, "no cross-packaging"):
            pack.package(args)

    def test_wrong_cargo_about_version_fails_before_build(self):
        _, item = self.record()
        manifest = self.manifest([item])
        metadata = self.metadata()

        def fake_run(*args, **kwargs):
            if args[:2] == ("rustc", "-vV"):
                return "host: test-host\n"
            if args[:2] == ("cargo", "metadata"):
                return json.dumps(metadata)
            if args[:2] == ("cargo-about", "--version"):
                return "cargo-about 0.9.4\n"
            self.fail(f"Unexpected command: {args}")

        with patch.object(pack, "ROOT", self.root), \
                patch.object(pack, "crate_notices"), \
                patch.object(pack, "run", side_effect=fake_run):
            with self.assertRaisesRegex(ValueError, "cargo-about 0.9.3"):
                pack.package_with_manifest(manifest, "linux", None)

    def test_bad_source_hash_stops_before_extraction_or_cmake(self):
        first = native.SOURCES[0]
        archive = self.file(f"{first[0].split('/')[-1]}-{first[3]}.tar.gz")
        with patch.object(native.shutil, "which", return_value="available"), \
                patch.object(native.subprocess, "run") as command:
            with self.assertRaisesRegex(ValueError, "Source SHA-256 mismatch"):
                native.build_native(self.root, "macos")
        self.assertEqual(command.call_count, 1)
        self.assertIn(str(archive), command.call_args.args[0])

    def test_heif_version_rejects_old_and_invalid_versions(self):
        for version in ("1.23.7", "1.23.7#1", "1.24.0", "2.0.0"):
            with self.subTest(version=version):
                native.check_heif_version(version)
        for version in ("1.23.5", "1.23.6", "1.23.7-rc1", "unknown", 123):
            with self.subTest(version=version), self.assertRaisesRegex(ValueError, "1.23.7"):
                native.check_heif_version(version)

    def test_unix_packaging_rejects_old_custom_heif_before_build(self):
        _, item = self.record()
        item["version"] = "1.23.6"
        with patch.object(pack, "run") as run:
            with self.assertRaisesRegex(ValueError, "1.23.7"):
                pack.package_with_manifest(self.manifest([item]), "linux", None)
            run.assert_not_called()

    def test_windows_version_check_command_rejects_old_version(self):
        script = str(Path(native.__file__).resolve())
        for version, expected in (("1.23.5", 1), ("1.23.7", 0), ("1.23.7#1", 0)):
            with self.subTest(version=version):
                result = subprocess.run([sys.executable, script, "--check-heif-version", version],
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode, expected, result.stderr)

    @unittest.skipUnless(os.name == "posix", "Requires fcntl package locking")
    def test_default_kit_is_reused_and_build_options_invalidate_it(self):
        for system, platform_name in (("macos", "darwin"), ("linux", "linux")):
            with self.subTest(system=system):
                root = self.root / system
                root.mkdir()
                args = argparse.Namespace(platform=system, native_manifest=None, crate_notices=None)

                def build(folder, selected_system):
                    self.assertEqual(selected_system, system)
                    manifest = folder / "native.json"
                    manifest.write_text("{}")
                    return manifest

                with patch.object(pack, "ROOT", root), \
                        patch.object(pack.sys, "platform", platform_name), \
                        patch.object(pack.shutil, "which", return_value="available"), \
                        patch.object(pack, "build_native", side_effect=build) as native_build, \
                        patch.object(pack, "package_with_manifest",
                                     side_effect=ValueError("Review Rust licence")) as package, \
                        patch.dict(os.environ, {"CFLAGS": "-O2"}):
                    for _ in range(2):
                        with self.assertRaisesRegex(ValueError, "Review Rust licence"):
                            pack.package(args)
                    self.assertEqual(native_build.call_count, 1)
                    first_kit = native_build.call_args.args[0]
                    self.assertEqual(package.call_count, 2)
                    self.assertTrue((first_kit / "native.json").is_file())
                    (first_kit / "native.json").unlink()
                    with self.assertRaisesRegex(ValueError, "Review Rust licence"):
                        pack.package(args)
                    self.assertEqual(native_build.call_count, 2)
                    other_root = root / "other"
                    other_root.mkdir()
                    with patch.object(pack, "ROOT", other_root), \
                            self.assertRaisesRegex(ValueError, "Review Rust licence"):
                        pack.package(args)
                    self.assertNotEqual(first_kit.name, native_build.call_args.args[0].name)
                    with patch.dict(os.environ, {"CFLAGS": "-O3"}), \
                            self.assertRaisesRegex(ValueError, "Review Rust licence"):
                        pack.package(args)
                    self.assertEqual(native_build.call_count, 4)
                    self.assertNotEqual(first_kit, native_build.call_args.args[0])

    def test_linux_cached_kit_links_the_release_build_before_relocation(self):
        library, item = self.record()
        item["sha256"] = hashlib.sha256(library.read_bytes()).hexdigest()
        manifest = self.manifest([item])
        metadata = self.metadata()
        executable = self.root / "target/test-host/release/turbocull"

        def fake_run(*args, **kwargs):
            if args[:2] == ("rustc", "-vV"):
                return "host: test-host\n"
            if args[:2] == ("cargo", "metadata"):
                return json.dumps(metadata)
            if args[:2] == ("cargo-about", "--version"):
                return "cargo-about 0.9.3\n"
            if args[0] == "cargo-about":
                return "{}"
            return ""

        with patch.object(pack, "ROOT", self.root), \
                patch.object(pack, "SOURCES", ()), \
                patch.object(pack, "dependency_graph") as graph, \
                patch.object(pack, "crate_notices"), \
                patch.object(pack, "cargo_about_notices"), \
                patch.object(pack, "run", side_effect=fake_run) as run, \
                patch.object(pack, "relocate", side_effect=ValueError("Reached relocation")) \
                as relocate, patch.dict(os.environ, {"LD_LIBRARY_PATH": str(self.root / "host")}):
            with self.assertRaisesRegex(ValueError, "Reached relocation"):
                pack.package_with_manifest(manifest, "linux", None, self.root)
        calls = run.call_args_list
        fetch = next(call for call in calls if call.args == ("cargo", "fetch", "--locked"))
        about = next(call for call in calls
                     if call.args[:4] == ("cargo-about", "about", "generate", "--frozen"))
        self.assertLess(calls.index(fetch), calls.index(about))
        self.assertEqual(fetch.kwargs, about.kwargs)
        build = next(call for call in calls if call.args[:2] == ("cargo", "build"))
        self.assertEqual(build.kwargs["env"]["TURBOJPEG_LIB_DIR"],
                         str(self.root / "prefix/lib"))
        loader_env = graph.call_args.args[3]
        self.assertNotIn("LD_LIBRARY_PATH", loader_env)
        self.assertEqual(relocate.call_args.args[4], loader_env)
        probe = next(call for call in calls if "--check-heif" in call.args)
        self.assertEqual(probe.kwargs["env"], loader_env)
        self.assertIn(("patchelf", "--set-rpath", str(self.root / "prefix/lib"),
                       str(executable)), [call.args for call in calls])

    def test_cached_native_files_are_checked_before_use(self):
        library, item = self.record()
        source = self.file("decoder-1.tar.gz", "pinned source")
        digest = hashlib.sha256(source.read_bytes()).hexdigest()
        item["sha256"] = hashlib.sha256(library.read_bytes()).hexdigest()
        manifest = self.manifest([item])
        sources = (("upstream/decoder", "v1", "decoder", "1", digest),)
        with patch.object(pack, "SOURCES", sources), \
                patch.object(pack, "dependency_graph", side_effect=ValueError("Reached graph")):
            with self.assertRaisesRegex(ValueError, "Reached graph"):
                pack.package_with_manifest(manifest, "linux", None, self.root)
            library.write_text("changed library")
            with self.assertRaisesRegex(ValueError, "Cached native library SHA-256 mismatch"):
                pack.package_with_manifest(manifest, "linux", None, self.root)
            library.write_text("test text")
            source.write_text("changed source")
            with self.assertRaisesRegex(ValueError, "Source SHA-256 mismatch"):
                pack.package_with_manifest(manifest, "linux", None, self.root)

    @unittest.skipUnless(os.name == "posix", "Requires fcntl package locking")
    @unittest.skipUnless(shutil.which("cargo") and shutil.which("rustc"), "Requires Rust")
    def test_version_bump_syncs_lockfile_before_release_build(self):
        manifest_text = ('[package]\nname = "turbocull_egui"\nversion = "{}"\nedition = "2024"\n'
                         '[[bin]]\nname = "turbocull"\npath = "src/main.rs"\n')
        cargo_manifest = self.file("Cargo.toml", manifest_text.format("0.1.0"))
        self.file("src/main.rs", "fn main() {}\n")
        pack.run("cargo", "generate-lockfile", cwd=self.root)
        cargo_manifest.write_text(manifest_text.format("1.0.0"))
        host = next(line.split(": ", 1)[1] for line in pack.run("rustc", "-vV").splitlines()
                    if line.startswith("host: "))
        archive = self.file(f"dist/turbocull-1.0.0-{host}.tar.gz")
        _, item = self.record()
        args = argparse.Namespace(platform="linux", native_manifest=self.manifest([item]),
                                  crate_notices=None)
        real_run = pack.run

        def stop_before_build(*command, **kwargs):
            if command[:2] == ("cargo", "build"):
                raise ValueError("Stopped before build")
            if command[:2] == ("cargo-about", "--version"):
                return "cargo-about 0.9.3\n"
            if command[0] == "cargo-about":
                return "{}"
            return real_run(*command, **kwargs)

        with patch.object(pack, "ROOT", self.root), patch.object(pack.sys, "platform", "linux"), \
                patch.object(pack.shutil, "which", return_value="available"), \
                patch.object(pack, "cargo_about_notices"), \
                patch.object(pack, "run", side_effect=stop_before_build), \
                patch.dict(os.environ, {"CARGO_TARGET_DIR": str(self.root / "target")}):
            with self.assertRaisesRegex(ValueError, "Stopped before build"):
                pack.package(args)
        self.assertIn('version = "1.0.0"', (self.root / "Cargo.lock").read_text())
        self.assertEqual(archive.read_text(), "test text")

    def test_heif_probe_refuses_missing_decoder_and_encoder_enabled_builds(self):
        for decoder, encoder in ((0, 0), (1, 1)):
            library = Mock()
            library.heif_init.return_value.code = 0
            library.heif_have_decoder_for_format.return_value = decoder
            library.heif_have_encoder_for_format.return_value = encoder
            with patch.object(pack.ctypes, "CDLL", return_value=library):
                with self.assertRaises(ValueError):
                    pack.check_heif(Path("/fixture"))
            library.heif_deinit.assert_called_once()

    @unittest.skipUnless(
        sys.platform == "darwin" and shutil.which("cc") or
        sys.platform == "linux" and all(shutil.which(tool) for tool in
                                      ("cc", "patchelf", "readelf", "ldd")),
        "Native integration test requires macOS tools or Linux cc/patchelf/binutils")
    def test_native_archive_replaces_existing_output_and_rolls_back_on_failure(self):
        # Independent synthetic C fixtures; not a claim about libheif or photo decoding.
        macos = sys.platform == "darwin"
        library, item = self.record("libheif.1.dylib" if macos else "libheif.so.1")
        fixture = self.file("heif.c", """
#include <unistd.h>
struct error { int code; int subcode; const char *message; };
struct error heif_init(void *p) { return (struct error){getpid() < 0, 0, ""}; }
void heif_deinit(void) {}
int heif_have_decoder_for_format(int f) { return 1; }
int heif_have_encoder_for_format(int f) { return 0; }
""")
        flags = ["-dynamiclib", "-Wl,-install_name," + str(library)] if macos else [
            "-shared", "-fPIC", "-Wl,-soname," + library.name]
        subprocess.run(["cc", *flags, str(fixture), "-o", str(library)], check=True)
        binary = self.root / "target/test-host/release/turbocull"
        binary.parent.mkdir(parents=True)
        main = self.file("main.c", """
#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "--version")) puts("TurboCull 0.1.0");
    if (argc > 1 && !strcmp(argv[1], "--export-icon")) {
        const unsigned char png[] = {137, 80, 78, 71, 13, 10, 26, 10};
        fwrite(png, 1, sizeof(png), stdout);
    }
    return 0;
}
""")
        subprocess.run(["cc", str(main), str(library), "-o", str(binary)], check=True)
        for licence in ("UNLICENSE", "LICENSE-MIT", "LICENSE-APACHE"):
            self.file(licence, "test fixture licence")
        self.file("crate/LICENSE", "test fixture MIT notice")
        extra_notice = self.file("extra-notice.txt", "test fixture additional notice")
        overrides = self.file("crate-notices.json", json.dumps({
            "example@1.0": {"reviewed": True, "source_url": "https://example.org/license",
                            "notices": [str(extra_notice)]},
            "dispatch@0.2.0": {"reviewed": True, "source_url": "https://example.org/dispatch",
                               "notices": [str(extra_notice)]}}))
        metadata = self.metadata()
        for crate, version in (("mutate_once", "0.1.1"), ("dispatch", "0.2.0"),
                               ("accesskit", "0.24.1"), ("image", "0.25.10"),
                               ("objc2", "0.5.2")):
            metadata["packages"].append(dict(metadata["packages"][1],
                                             id=crate, name=crate, version=version))
            metadata["resolve"]["nodes"][0]["deps"].append(
                {"pkg": crate, "dep_kinds": [{"kind": None}]})
            metadata["resolve"]["nodes"].append({"id": crate, "deps": []})
        manifest = self.manifest([item])
        real_run = pack.run
        real_which = shutil.which

        def fake_which(tool):
            if tool in ("cargo", "cargo-about", "rustc"):
                return tool
            return real_which(tool)

        def fake_build(*args, **kwargs):
            if macos and args[0].endswith("/turbocull") and args[1:] in (
                    ("--version",), ("--check-settings",)):
                self.assertFalse(Path(args[0]).is_relative_to(self.root / "dist"),
                                 "macOS smoke test must not run inside the output directory")
            if args[0] == "cargo-about":
                if args[1:] == ("--version",):
                    return "cargo-about 0.9.3\n"
                return json.dumps({"licenses": [{
                    "id": "MIT", "text": "generated licence", "source_path": None,
                    "used_by": [{"crate": {"name": "example", "version": "1.0"}}]}]})
            if args[0] == "cargo":
                return json.dumps(metadata) if args[1] == "metadata" else ""
            if args[0] == "rustc":
                return "host: test-host\n"
            return real_run(*args, **kwargs)

        args = argparse.Namespace(platform="macos" if macos else "linux", native_manifest=manifest,
                                  crate_notices=None)
        with patch.object(pack, "ROOT", self.root), \
                patch.object(pack.shutil, "which", side_effect=fake_which), \
                patch.object(pack, "run", side_effect=fake_build):
            pack.package(args)
            archive = self.root / "dist/turbocull-0.1.0-test-host.tar.gz"
            checksum = Path(str(archive) + ".sha256")
            with tarfile.open(archive) as bundle:
                member = bundle.extractfile("turbocull-0.1.0-test-host/THIRD-PARTY-NOTICES.txt")
                assert member is not None
                report = member.read().decode()
            self.assertIn("Copyright (c) 2019 KAMADA Ken'ichi", report)
            self.assertIn("rust-dispatch/tree/82d6c7a5", report)
            self.assertIn("Copyright 2015 The Chromium Authors", report)
            self.assertIn("Independent JPEG Group", report)
            self.assertIn("Copyright (c) Steven Sheldon", report)
            args.crate_notices = overrides
            archive.write_text("old archive")
            checksum.write_text("old checksum")
            pack.package(args)
            before = archive.read_bytes()
            before_checksum = checksum.read_text()
            real_replace = os.replace

            def fail_about(*command, **kwargs):
                if command[:3] == ("cargo-about", "about", "generate"):
                    raise subprocess.CalledProcessError(1, command)
                return fake_build(*command, **kwargs)

            with patch.object(pack, "run", side_effect=fail_about), \
                    self.assertRaises(subprocess.CalledProcessError):
                pack.package(args)
            self.assertEqual(before, archive.read_bytes())
            self.assertEqual(before_checksum, checksum.read_text())

            def fail_archive_replace(source, destination):
                if Path(destination) == archive:
                    self.assertTrue(Path(source).is_relative_to(archive.parent))
                    raise OSError("Archive replacement failed")
                return real_replace(source, destination)

            with patch.object(pack.os, "replace", side_effect=fail_archive_replace), \
                    self.assertRaisesRegex(OSError, "Archive replacement failed"):
                pack.package(args)
            self.assertEqual(before, archive.read_bytes())
            self.assertEqual(before_checksum, checksum.read_text())
        with tarfile.open(archive) as bundle:
            names = bundle.getnames()
            self.assertTrue(any(name.endswith("/lib/" + library.name) for name in names))
            self.assertTrue(any(name.endswith("/SOURCES/0-source.tar.gz") for name in names))
            if not macos:
                self.assertIn("turbocull-0.1.0-test-host/turbocull.png", names)
            for licence in ("UNLICENSE", "LICENSE-MIT", "LICENSE-APACHE"):
                self.assertTrue(any(name.endswith(f"/LICENSES/TurboCull-{licence}.txt")
                                    for name in names), licence)
            self.assertIn("turbocull-0.1.0-test-host/LICENSES/libheif-1.23.7.txt", names)
            self.assertFalse(any(name.endswith(".c") for name in names))
            extracted = self.root / "extracted"
            bundle.extractall(extracted)
        report = (extracted / "turbocull-0.1.0-test-host/THIRD-PARTY-NOTICES.txt").read_text()
        native_report = (extracted / "turbocull-0.1.0-test-host/NATIVE-NOTICES.txt").read_text()
        self.assertIn("LICENSES/libheif-1.23.7.txt", native_report)
        self.assertIn("test fixture MIT notice", report)
        self.assertIn("test fixture additional notice", report)
        self.assertIn("Copyright (c) 2019 KAMADA Ken'ichi", report)
        self.assertIn("Copyright 2015 The Chromium Authors", report)
        self.assertIn("Independent JPEG Group", report)
        self.assertIn("Copyright (c) Steven Sheldon", report)
        self.assertIn("https://example.org/dispatch", report)
        self.assertNotIn("rust-dispatch/tree/82d6c7a5", report)
        generated = (extracted / "turbocull-0.1.0-test-host/CARGO-ABOUT-NOTICES.txt").read_text()
        self.assertIn("generated licence", generated)
        self.assertIn("example 1.0", generated)
        # Remove the original fixture library to expose fallback to a developer prefix.
        library.rename(library.with_name(library.name + ".unavailable"))
        launcher = extracted / "turbocull-0.1.0-test-host/turbocull"
        self.assertEqual(real_run(str(launcher), "--version").strip(), "TurboCull 0.1.0")
        heif = launcher.parent / "lib" / library.name
        real_run(sys.executable, str(Path(pack.__file__)), "--check-heif", str(heif),
                 env=dict(pack.os.environ, LIBHEIF_PLUGIN_PATH=str(heif.parent / "heif-plugins")))
        expected = f"{hashlib.sha256(before).hexdigest()}  {archive.name}\n"
        self.assertEqual(Path(str(archive) + ".sha256").read_text(), expected)


if __name__ == "__main__":
    unittest.main()
