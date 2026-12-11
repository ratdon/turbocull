"""Build the pinned native inputs for the Unix alpha packager."""

import argparse
import hashlib
import json
import os
import re
import shlex
import shutil
import subprocess

from package_notices import require


# Exact upstream release assets, not generated tag tarballs.
SOURCES = (
    ("strukturag/libde265", "v1.1.3", "libde265", "1.1.3",
     "554228bd17788c99a7e63b37ab5634722190e6e2bf60c1dcb01cef328e133905",
     "LGPL-3.0-or-later", ("COPYING",),
     ("ENABLE_ENCODER=OFF", "ENABLE_SDL=OFF")),
    ("strukturag/libheif", "v1.23.7", "libheif", "1.23.7",
     "f7483e818503ea6224c8863e4a56ac02c7089021a98472c811c12aa19faf2475",
     "LGPL-3.0-or-later", ("COPYING",),
     ("ENABLE_PLUGIN_LOADING=OFF", "WITH_LIBDE265=ON", "WITH_LIBDE265_PLUGIN=OFF",
      "WITH_X265=OFF", "WITH_X264=OFF", "WITH_AOM_ENCODER=OFF", "WITH_AOM_DECODER=OFF",
      "WITH_OpenH264_DECODER=OFF", "WITH_LIBSHARPYUV=OFF", "WITH_EXAMPLES=OFF",
      "WITH_GDK_PIXBUF=OFF", "BUILD_TESTING=OFF", "BUILD_DOCUMENTATION=OFF")),
    ("libjpeg-turbo/libjpeg-turbo", "3.2.1", "libturbojpeg", "3.2.1",
     "c27ad72a68da151177929aa969ae773a2da5ac2af9ce946079314fdac8cece7f",
     "IJG AND BSD-3-Clause AND BSD-2-Clause AND Zlib AND libpng-2.0",
     ("LICENSE.md", "README.ijg", "src/spng/LICENSE", "src/spng/zlib/LICENSE"),
     ("ENABLE_SHARED=ON", "ENABLE_STATIC=OFF", "REQUIRE_SIMD=ON", "WITH_TURBOJPEG=ON",
      "WITH_SYSTEM_SPNG=OFF", "WITH_SYSTEM_ZLIB=OFF")),
)


def check_heif_version(version):
    match = (re.fullmatch(r"([0-9]+)\.([0-9]+)\.([0-9]+)(?:#[0-9]+)?", version)
             if isinstance(version, str) else None)
    require(match is not None and tuple(map(int, match.groups())) >= (1, 23, 7),
            f"libheif 1.23.7 or later required; found {version!r}")


def file_sha256(path):
    with path.open("rb") as stream:
        digest = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_source(archive, expected):
    require(file_sha256(archive) == expected, f"Source SHA-256 mismatch: {archive.name}")


def build_native(kit, system):
    for tool in ("cmake", "curl", "tar"):
        require(shutil.which(tool), f"Missing native kit tool: {tool}")
    prefix = kit / "prefix"
    lib = prefix / "lib"
    suffix = "dylib" if system == "macos" else "so"
    loader = (f"CMAKE_INSTALL_NAME_DIR={lib}" if system == "macos"
              else f"CMAKE_INSTALL_RPATH={lib}")
    libraries = []
    for repo, tag, library, version, digest, license_name, notices, options in SOURCES:
        name = f"{repo.split('/')[-1]}-{version}"
        archive = kit / f"{name}.tar.gz"
        url = f"https://github.com/{repo}/releases/download/{tag}/{archive.name}"
        subprocess.run(["curl", "--fail", "--location", "--silent", "--show-error",
                        "--proto", "=https", "--proto-redir", "=https",
                        "--output", str(archive), url], check=True)
        verify_source(archive, digest)
        subprocess.run(["tar", "-xf", str(archive), "-C", str(kit)], check=True)
        source = kit / name
        build = kit / f"build-{name}"
        build_options = ("BUILD_SHARED_LIBS=ON", "CMAKE_BUILD_TYPE=Release",
                         "CMAKE_INSTALL_LIBDIR=lib", *options)
        if library == "libheif":
            # Use exactly the decoder just built, not a package from the host.
            build_options += (f"LIBDE265_INCLUDE_DIR={prefix / 'include'}",
                              f"LIBDE265_LIBRARY={lib / f'libde265.{suffix}'}")
        flags = [f"-D{option}" for option in (
            *build_options, f"CMAKE_INSTALL_PREFIX={prefix}", loader)]
        subprocess.run(["cmake", "-S", str(source), "-B", str(build), *flags], check=True)
        subprocess.run(["cmake", "--build", str(build), "--parallel",
                        str(min(8, os.cpu_count() or 1))], check=True)
        subprocess.run(["cmake", "--install", str(build)], check=True)
        path = (lib / f"{library}.{suffix}").resolve(strict=True)
        item = {"path": str(path.relative_to(kit)), "version": version,
                "license": license_name, "source_url": url, "reviewed": True,
                "sha256": file_sha256(path),
                "notices": [f"{name}/{notice}" for notice in notices]}
        if library == "libheif":
            item["role"] = "heif"
        if license_name.startswith("LGPL"):
            option_text = " ".join("-D" + shlex.quote(option)
                                   for option in build_options if not option.startswith("LIBDE265_"))
            decoder = ("\nBuild and install libde265 first into the same prefix; add "
                       "-DLIBDE265_INCLUDE_DIR=\"$prefix/include\" and "
                       f"-DLIBDE265_LIBRARY=\"$prefix/lib/libde265.{suffix}\"."
                       if library == "libheif" else "")
            item.update(source_archive=archive.name, build_instructions=(
                f"Extract the matching source above; choose an absolute install directory `prefix`."
                f"{decoder}\n"
                f"cmake -S {name} -B build-{name} "
                f"-DCMAKE_INSTALL_PREFIX=\"$prefix\" {option_text}\n"
                f"cmake --build build-{name}; cmake --install build-{name}\n"
                f"Keep the existing ABI and aliases. Replace lib/{path.name} with the built library."
                + ("\nUse install_name_tool to set the dylib ID to @rpath/"
                   f"{path.name} and use @loader_path for dependencies inside lib/."
                   if system == "macos" else
                   "\nSet the replacement RUNPATH to '$ORIGIN' with patchelf.")))
        libraries.append(item)
    manifest = kit / "native.json"
    temporary = kit / ".native.json.tmp"
    temporary.write_text(json.dumps({"schema": 1, "libraries": libraries}, indent=2),
                         encoding="utf-8")
    os.replace(temporary, manifest)
    return manifest


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Check the packaged libheif version.")
    parser.add_argument("--check-heif-version", required=True)
    args = parser.parse_args()
    try:
        check_heif_version(args.check_heif_version)
    except ValueError as error:
        parser.exit(1, f"{error}\n")
