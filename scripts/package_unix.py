"""Build a native-host, relocatable archive. No third-party Python modules."""

import argparse
import ctypes
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

if os.name == "posix":
    import fcntl

from package_native import SOURCES, build_native, check_heif_version, file_sha256, verify_source
from package_notices import (
    cargo_about_notices, crate_notices, default_crate_notices, native_notices, read_manifest, require,
)


ROOT = Path(__file__).resolve().parent.parent
# Only OS ABI/desktop/driver libraries stay on the host. Other dependencies need records.
LINUX_SYSTEM = re.compile(
    r"^(linux-vdso\.so.*|ld-linux[^/]*|lib(c|m|dl|pthread|rt|resolv|util|"
    r"gcc_s|stdc\+\+)\.so(?:\..*)?)$"
)


def run(*args, env=None, cwd=None):
    return subprocess.run(args, check=True, text=True, stdout=subprocess.PIPE,
                          env=env, cwd=cwd).stdout


def is_system(name, system):
    if system == "macos":
        return name.startswith(("/usr/lib/", "/System/Library/"))
    return bool(LINUX_SYSTEM.fullmatch(Path(name).name))


def references(path, system, env=None):
    if system == "macos":
        output = run("otool", "-L", str(path))
        return [line.strip().split(" (compatibility version", 1)[0]
                for line in output.splitlines()[1:] if line.strip()]
    output = run("ldd", str(path), env=env)
    result = []
    for line in output.splitlines():
        line = line.strip()
        require("not found" not in line, f"Unresolved dependency of {path}: {line}")
        if "=>" in line:
            name, destination = line.split("=>", 1)
            result.append((name.strip(), destination.strip().split(" (", 1)[0]))
        elif line.startswith("/"):
            name = line.split(" (", 1)[0]
            result.append((Path(name).name, name))
        else:
            require(not line or line.startswith("linux-vdso."),
                    f"Unexpected ldd output for {path}: {line}")
    return result


def dependency_graph(executable, records, system, env=None):
    graph = {}
    # Preserve loader names (SONAMEs), not just real filenames.
    aliases = {}
    basenames = {}
    queue = [executable] + list(records)
    for path in queue:
        require(not re.search(r"x26[45]", path.name, re.I), f"GPL encoder refused: {path}")
        require(path.name not in basenames or basenames[path.name] == path,
                f"Library basename collision: {path.name}")
        basenames[path.name] = path
        aliases[path.name] = path
    while queue:
        path = queue.pop()
        if path in graph:
            continue
        edges = []
        for reference in references(path, system, env):
            name, location = reference if system == "linux" else (reference, reference)
            require(not re.search(r"x26[45]", name, re.I), f"GPL encoder refused: {name}")
            if is_system(name, system):
                continue
            if system == "macos" and name.startswith("@"):
                # @rpath has no portable absolute meaning. Match only an explicit record.
                matches = [candidate for candidate in records
                           if candidate.name == Path(name).name
                           or Path(records[candidate]["path"]).name == Path(name).name]
                require(len(matches) == 1, f"Unresolved/ambiguous Mach-O reference: {name}")
                dependency = matches[0]
            else:
                dependency = Path(location).resolve(strict=True)
            if dependency == path:
                continue  # Mach-O's LC_ID_DYLIB is also printed by otool -L.
            require(dependency in records, f"Missing reviewed native record: {dependency}")
            alias = Path(name).name
            require(alias not in aliases or aliases[alias] == dependency,
                    f"Library loader-name collision: {alias}")
            aliases[alias] = dependency
            edges.append((name, dependency))
            queue.append(dependency)
        graph[path] = edges
    return graph, aliases


def relocate(executable, records, stage, system, env=None):
    graph, aliases = dependency_graph(executable, records, system, env)
    lib = stage / "lib"
    lib.mkdir()
    plugins = lib / "heif-plugins"
    plugins.mkdir()
    binary = stage / "turbocull-bin"
    shutil.copyfile(executable, binary)
    binary.chmod(0o755)
    destinations = {executable: binary}
    for path, item in records.items():
        destination = (plugins if item.get("role") == "plugin" else lib) / path.name
        shutil.copyfile(path, destination)
        destination.chmod(0o755)
        destinations[path] = destination
    for alias, path in aliases.items():
        if path == executable:
            continue
        destination = destinations[path]
        link = lib / alias
        if link != destination:
            require(not link.exists(), f"Alias collision: {link}")
            link.symlink_to(os.path.relpath(destination, lib))
    for source, edges in graph.items():
        destination = destinations[source]
        if system == "macos":
            if source != executable:
                run("install_name_tool", "-id", "@rpath/" + source.name, str(destination))
            for name, dependency in edges:
                relative = os.path.relpath(destinations[dependency], destination.parent)
                run("install_name_tool", "-change", name, "@loader_path/" + relative,
                    str(destination))
            # Ad-hoc signatures support Apple Silicon and remain replaceable.
            run("codesign", "--force", "--sign", "-", str(destination))
        else:
            rpath = "$ORIGIN/lib" if source == executable else "$ORIGIN:$ORIGIN/.."
            run("patchelf", "--force-rpath", "--set-rpath", rpath, str(destination))
    return destinations


def write_launcher(stage, records, destinations, system):
    heif = next(path for path, item in records.items() if item.get("role") == "heif")
    library = destinations[heif].relative_to(stage).as_posix()
    # Do not inherit developer overrides or search the host's libheif plugin directory.
    if system == "linux":
        import shlex
        text = Path(__file__).with_name("linux-launcher.sh").read_text(encoding="utf-8")
        text = text.replace("@HEIF_LIBRARY@", shlex.quote(library))
    else:
        text = """#!/bin/sh
set -eu
base=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
export TURBOCULL_LIBHEIF="$base/LIBRARY"
export LIBHEIF_PLUGIN_PATH="$base/lib/heif-plugins"
exec "$base/turbocull-bin" "$@"
""".replace("LIBRARY", library)
    (stage / "turbocull").write_text(text, encoding="utf-8")
    (stage / "turbocull").chmod(0o755)
    return heif


def write_linux_icon(binary, stage, env=None):
    icon = stage / "turbocull.png"
    with icon.open("wb") as output:
        subprocess.run([str(binary), "--export-icon"], stdout=output, check=True, env=env)
    with icon.open("rb") as source:
        require(source.read(8) == b"\x89PNG\r\n\x1a\n", "Invalid exported application icon")


def verify_relocation(destinations, stage, relocated, system, env=None):
    inventory = {}
    for path in destinations.values():
        relative = path.relative_to(stage)
        actual = relocated / relative
        refs = references(actual, system, env)
        for reference in refs:
            name, location = reference if system == "linux" else (reference, reference)
            if is_system(name, system):
                continue
            if system == "macos":
                if name == "@rpath/" + actual.name and actual.name != "turbocull-bin":
                    continue
                require(name.startswith("@loader_path/"),
                        f"Non-relocatable Mach-O reference: {actual}: {name}")
                resolved = (actual.parent / name[len("@loader_path/"):]).resolve(strict=True)
            else:
                resolved = Path(location).resolve(strict=True)
            require(relocated.resolve() in resolved.parents,
                    f"Dependency escaped bundle: {actual}: {name}")
        inventory[str(relative)] = refs
    return inventory


def abi_requirements(destinations, system):
    result = {}
    for path in destinations.values():
        if system == "linux":
            output = run("readelf", "--version-info", str(path))
            versions = sorted(set(re.findall(r"\b(?:GLIBC|GLIBCXX|CXXABI)_[0-9.]+", output)))
        else:
            output = run("otool", "-l", str(path))
            versions = re.findall(r"\bminos ([0-9.]+)", output)
            versions += re.findall(r"cmd LC_VERSION_MIN_MACOSX\s+cmdsize \d+\s+version ([0-9.]+)",
                                   output)
        result[path.name] = versions
    return result


def check_heif(path):
    library = ctypes.CDLL(str(path))
    library.heif_init.argtypes = [ctypes.c_void_p]

    class Error(ctypes.Structure):
        _fields_ = [("code", ctypes.c_int), ("subcode", ctypes.c_int),
                    ("message", ctypes.c_char_p)]

    library.heif_init.restype = Error
    library.heif_have_decoder_for_format.argtypes = [ctypes.c_int]
    library.heif_have_decoder_for_format.restype = ctypes.c_int
    library.heif_have_encoder_for_format.argtypes = [ctypes.c_int]
    library.heif_have_encoder_for_format.restype = ctypes.c_int
    library.heif_deinit.argtypes = []
    library.heif_deinit.restype = None
    require(library.heif_init(None).code == 0, "Packaged libheif initialization failed")
    try:
        require(library.heif_have_decoder_for_format(1) != 0,
                "Packaged libheif has no HEVC decoder (libde265)")
        require(library.heif_have_encoder_for_format(1) == 0,
                "HEVC encoder present; use a decoder-only libheif build")
    finally:
        library.heif_deinit()


def package(args):
    system = "macos" if sys.platform == "darwin" else sys.platform
    require(system == args.platform, f"Run this script on {args.platform}; no cross-packaging")
    for tool in (["cargo", "cargo-about", "rustc", "otool", "install_name_tool", "codesign"]
                 if system == "macos"
                 else ["cargo", "cargo-about", "rustc", "ldd", "patchelf", "getconf", "readelf"]):
        require(shutil.which(tool), f"Missing packaging tool: {tool}")
    output = ROOT / "dist"
    output.mkdir(exist_ok=True)
    with (output / ".unix-package.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if args.native_manifest is not None:
            package_with_manifest(args.native_manifest, system, args.crate_notices)
        else:
            options = {key: value for key, value in os.environ.items()
                       if key.startswith(("CMAKE_", "PKG_CONFIG_")) or key in {
                           "PATH", "CC", "CXX", "AR", "RANLIB", "CPPFLAGS", "CFLAGS",
                           "CXXFLAGS", "LDFLAGS", "SDKROOT", "MACOSX_DEPLOYMENT_TARGET"}}
            identity = json.dumps([system, platform.platform(), platform.machine(),
                                   str(output.resolve()), options], sort_keys=True).encode()
            recipe = Path(__file__).with_name("package_native.py").read_bytes()
            key = hashlib.sha256(recipe + identity).hexdigest()
            kit = (output / ".native-kits" / key).resolve()
            kit.mkdir(parents=True, exist_ok=True)
            manifest = kit / "native.json"
            if manifest.exists():
                print(f"Reusing native kit: {kit}")
            else:
                print(f"Building native kit: {kit}", flush=True)
                build_native(kit, system)
            package_with_manifest(manifest, system, args.crate_notices, kit)


def package_with_manifest(manifest_path, system, crate_overrides, kit=None):
    manifest_path = manifest_path.resolve(strict=True)
    records = read_manifest(manifest_path)
    heif = next(item for item in records.values() if item.get("role") == "heif")
    check_heif_version(heif["version"])
    manifest = json.loads(manifest_path.read_text())
    env = None
    loader_env = None
    if kit is not None:
        if system == "linux":
            loader_env = {key: value for key, value in os.environ.items()
                          if not key.startswith("LD_")}
        for repo, _, _, version, digest, *_ in SOURCES:
            name = f"{repo.split('/')[-1]}-{version}.tar.gz"
            verify_source(kit / name, digest)
        for path, item in records.items():
            require(file_sha256(path) == item["sha256"],
                    f"Cached native library SHA-256 mismatch: {path}")
        lib = kit / "prefix" / "lib"
        env = dict(os.environ, CARGO_TARGET_DIR=str(kit / "target"), TURBOJPEG_SOURCE="explicit",
                   TURBOJPEG_LIB_DIR=str(lib), TURBOJPEG_INCLUDE_DIR=str(lib.parent / "include"),
                   TURBOJPEG_STATIC="0", TURBOJPEG_DYNAMIC="1")
        for path, item in records.items():
            dependency_graph(path, records, system, loader_env)
            if item.get("role") == "heif":
                run(sys.executable, str(Path(__file__).resolve()), "--check-heif", str(path),
                    env=loader_env)
    host = next(line.split(": ", 1)[1] for line in run("rustc", "-vV").splitlines()
                if line.startswith("host: "))
    # Allow Cargo to sync the lockfile before the locked release build.
    metadata = json.loads(run("cargo", "metadata", "--format-version", "1",
                              "--filter-platform", host, cwd=ROOT, env=env))
    desktop = next(item for item in metadata["packages"] if item["name"] == "turbocull_egui")
    version = desktop["version"]
    require(re.fullmatch(r"[0-9A-Za-z.+-]+", version), "Unsafe version string")
    executable = Path(metadata["target_directory"]) / host / "release" / "turbocull"
    name = f"turbocull-{version}-{host}"
    output = ROOT / "dist"
    output.mkdir(exist_ok=True)
    archive = output / (name + ".tar.gz")
    checksum = output / (name + ".tar.gz.sha256")
    with tempfile.TemporaryDirectory(prefix=".unix-package-", dir=output) as publication, \
            tempfile.TemporaryDirectory(prefix="turbocull-package-",
                                        dir=None if system == "macos" else publication) as temporary:
        stage = Path(temporary) / name
        stage.mkdir()
        overrides = manifest.get("crate_notices")
        base = manifest_path.parent
        if crate_overrides is not None:
            require(overrides is None, "Use only one crate notice override file")
            overrides = json.loads(crate_overrides.read_text(encoding="utf-8"))
            base = crate_overrides.resolve().parent
        defaults = default_crate_notices()
        if overrides is not None:
            defaults.update(overrides)
        crate_notices(metadata, stage, defaults, base)
        require(run("cargo-about", "--version").strip() == "cargo-about 0.9.3",
                "Packaging requires cargo-about 0.9.3")
        # cargo-about filters targets only after resolving workspace metadata.
        run("cargo", "fetch", "--locked", cwd=ROOT, env=env)
        about = json.loads(run("cargo-about", "about", "generate", "--frozen", "--fail",
                               "--target", host, "--manifest-path",
                               str(ROOT / "crates/turbocull_egui/Cargo.toml"), "--config",
                               str(Path(__file__).resolve().parent / "cargo-about.toml"),
                               "--format", "json", cwd=ROOT, env=env))
        cargo_about_notices(about, stage)
        # Always ask Cargo to check freshness. Explicit host target also handles CARGO_BUILD_TARGET.
        run("cargo", "build", "--release", "--locked", "--target", host,
            "-p", "turbocull_egui", "--bin", "turbocull", cwd=ROOT, env=env)
        if kit is not None and system == "linux":
            run("patchelf", "--set-rpath", str(lib), str(executable))
        destinations = relocate(executable, records, stage, system, loader_env)
        heif = write_launcher(stage, records, destinations, system)
        if system == "linux":
            write_linux_icon(destinations[executable], stage, loader_env)
        (stage / "LICENSES").mkdir()
        for source, target in (("UNLICENSE", "TurboCull-UNLICENSE.txt"),
                               ("LICENSE-MIT", "TurboCull-LICENSE-MIT.txt"),
                               ("LICENSE-APACHE", "TurboCull-LICENSE-APACHE.txt")):
            shutil.copyfile(ROOT / source, stage / "LICENSES" / target)
        native = native_notices(records, stage)
        (stage / "NATIVE-NOTICES.txt").write_text(native, encoding="utf-8")
        (stage / "README.txt").write_text(
            f"TurboCull {version}: unsigned archive. Start: ./turbocull\n"
            "Keep the complete extracted directory. Test only disposable photo copies.\n"
            "Uninstall: remove the extracted directory; user decisions/settings stay.\n"
            "Native library notices and replacement/source instructions: NATIVE-NOTICES.txt.\n"
            "Rust licence and notice reports: CARGO-ABOUT-NOTICES.txt and "
            "THIRD-PARTY-NOTICES.txt.\n"
            "macOS: no .app, notarisation or Gatekeeper approval is supplied.\n"
            "Linux: glibc/loader, compiler runtime, desktop portal/backend, graphics driver,\n"
            "X11/Wayland session and Vulkan support must come from the target OS.\n"
            "On Linux, a normal launch installs a per-user desktop entry if none exists.\n"
            "The entry points to this folder and stays after the folder is moved or removed.\n"
            "The bundle is NOT universal across architectures, glibc versions or musl.\n"
            "Required OS ABI versions: see BUILD-INFO.json; test on each target system.\n")
        info = {"target": host, "system": platform.platform(), "rustc": run("rustc", "-vV"),
                "libc": run("getconf", "GNU_LIBC_VERSION").strip() if system == "linux" else None,
                "os_release": Path("/etc/os-release").read_text() if system == "linux" else None,
                "macos_version": platform.mac_ver()[0] if system == "macos" else None,
                "abi_requirements": abi_requirements(destinations, system),
                "native": [{key: value for key, value in item.items()
                            if key not in {"notices", "source"}} for item in records.values()]}
        (stage / "BUILD-INFO.json").write_text(json.dumps(info, indent=2))
        # Move to a new path before smoke tests to expose references to the staging location.
        relocated = Path(temporary) / "relocated bundle"
        stage.rename(relocated)
        env = {key: value for key, value in os.environ.items()
               if not key.startswith(("DYLD_", "LD_", "TURBOCULL_", "LIBHEIF_"))}
        home = Path(temporary) / "smoke-home"
        home.mkdir()
        env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / "config"),
                   XDG_STATE_HOME=str(home / "state"))
        env["LIBHEIF_PLUGIN_PATH"] = str(relocated / "lib" / "heif-plugins")
        reported = run(str(relocated / "turbocull"), "--version", env=env).strip()
        require(reported == f"TurboCull {version}", f"Packaged binary version mismatch: {reported}")
        print(reported)
        run(str(relocated / "turbocull"), "--check-settings", env=env)
        run(sys.executable, str(Path(__file__).resolve()), "--check-heif",
            str(relocated / destinations[heif].relative_to(stage)), env=env)
        info["dependencies"] = verify_relocation(destinations, stage, relocated, system, env)
        (relocated / "BUILD-INFO.json").write_text(json.dumps(info, indent=2))
        packed = Path(publication) / archive.name
        with tarfile.open(packed, "w:gz") as bundle:
            bundle.add(relocated, arcname=name)
        digest = hashlib.sha256()
        with packed.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
        sum_file = Path(publication) / checksum.name
        sum_file.write_text(f"{digest.hexdigest()}  {archive.name}\n")
        previous_checksum = Path(publication) / "previous.sha256"
        had_checksum = os.path.lexists(checksum)
        if had_checksum:
            os.link(checksum, previous_checksum, follow_symlinks=False)
        os.replace(sum_file, checksum)
        try:
            os.replace(packed, archive)
        except OSError:
            if had_checksum:
                os.replace(previous_checksum, checksum)
            else:
                checksum.unlink()
            raise
    print(archive)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=["macos", "linux"])
    parser.add_argument("--native-manifest", type=Path,
                        help="Use a reviewed manifest instead of building the pinned native kit")
    parser.add_argument("--crate-notices", type=Path,
                        help="Reviewed crate notice overrides as a JSON object; docs/release.md")
    parser.add_argument("--check-heif", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    try:
        if args.check_heif:
            check_heif(args.check_heif)
        else:
            require(args.platform, "--platform is required")
            package(args)
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Packaging failed: {error}\n")


if __name__ == "__main__":
    main()
