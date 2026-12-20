# Release guide

<!-- TOC:BEGIN -->
<details>
<summary>Table of Contents</summary>

- [Promote changes from private development](#promote-changes-from-private-development)
- [Build and draft releases](#build-and-draft-releases)
- [Runtime dependencies and notices in CI](#runtime-dependencies-and-notices-in-ci)
- [Windows installer and native source](#windows-installer-and-native-source)
- [macOS and Linux](#macos-and-linux)
  - [Build a local archive](#build-a-local-archive)
  - [Review native sources and notices](#review-native-sources-and-notices)
- [Before publishing](#before-publishing)

</details>
<!-- TOC:END -->

## Promote changes from private development

1. Use a separate public checkout. Branch from the public `main`, or use the clean public snapshot for the first release.
2. Apply only reviewed changes as patches, or cherry-pick individual reviewed commits. Do not merge the private branch or push private refs or tags.
3. Put user-facing features and verified platform status in the [README](../readme.md), technical contracts in the [design specification](design-doc.md), and changes to ownership or data flow in the [architecture guide](architecture.md). Update the [contributor guide](contribute.md) for commands, dependencies and workflows, and this page for packaging, licensing and distribution checks. Translate links to public destinations rather than copying the private docs tree. Keep private evidence, planning, fixtures and credentials out of public commits and archives.
4. Check links, run `python scripts/doc_toc.py --check`, and run the relevant tests. Keep automated, partial hands-on, and clean-machine results separate. Review the changes, commit messages and archives before pushing. Homebrew builds from public `main`, so review each push there as user-facing, even without a release tag.

## Build and draft releases

[CI](../.github/workflows/ci.yml) tests and packages on Windows x64, macOS Apple Silicon, and `ubuntu-latest` x64. Ubuntu 24.04 x64 runs workspace tests and a runtime decoder probe from source; it does not produce an archive or verify that the release archive runs on 24.04. Pull requests check packages without uploading them. Pushes to `main` that run the platform matrix and [manual CI runs](contribute.md#test-on-a-github-hosted-runner) upload packages and checksums. Only pushes to `main` that run the platform matrix can trigger a release.

| Runner | Tagged assets (each with a `.sha256` file) |
| :--- | :--- |
| Windows Server 2022 x64 | `turbocull-windows-x64.zip` and `turbocull-windows-x64-setup.exe` |
| macOS 15 Apple Silicon | `turbocull-aarch64-apple-darwin.tar.gz` |
| `ubuntu-latest` x64 | `turbocull-x86_64-unknown-linux-gnu.tar.gz` |

CI and local builds keep versioned filenames. The release workflow verifies those packages, removes the version from each upload name, and regenerates the checksum files with the new names. Keep these names in sync with the [README downloads](../readme.md#downloads). GitHub's `releases/latest` links skip drafts and releases marked as prereleases. To feature an alpha there, clear the prerelease checkbox and mark it as latest when publishing.

Local packaging scripts let Cargo sync `Cargo.lock` before any release build, which still uses `--locked`. Commit `Cargo.lock` with the version change so locked CI checks can run.

Local smoke tests and hands-on checks do not certify assets built from a different revision or toolchain. Repeat checks against the exact public package and record which OS, installer or archive, and workflows were exercised.

To enable automatic **draft** creation, set `TURBOCULL_DRAFT_RELEASES` to `true` under **Settings > Secrets and variables > Actions > Variables**. The release job uses the built-in token with `contents: write`; repository rules must allow it to create `v*` tags and releases. Without the variable, CI still uploads artifacts but creates no tag or draft.

After the entire matrix passes, CI calls the [release workflow](../.github/workflows/release.yml) in the same run. It checks the tested commit's workspace version, verifies all four packages and checksums, and creates `v<version>` at the tested SHA if it is still the tip of `main`. No manual tag push is needed. An existing lightweight or annotated tag is reused only if it resolves to the tested commit. Tags on other commits and existing drafts or releases are skipped.

The draft starts with a **Downloads** section linking to each platform's packages and checksums, then GitHub's source archives. The automatically generated changelog follows. Prerelease versions are marked automatically. Review the eight uploaded files and notes, then publish manually. The package links work once the release is published.

If drafting fails, inspect **Releases** for a partial draft. Remove only the incomplete draft, keeping the tag, then choose **Re-run failed jobs** on the original CI run while its artifacts are available. A retry can reuse the tag only at that run's SHA. Never move an existing tag to a different build.

New tags use a non-forced Git push. If an older run failed with `Reference update failed (HTTP 422)` while creating a tag through the REST API, rerunning it uses the same workflow revision. To recover that exact build, first verify the tag is absent, the packages passed verification and the tested SHA is still the tip of `main`. Run `git push origin <tested-sha>:refs/tags/v<version>` with the run's full SHA and workspace version, then re-run the failed job.

If CI succeeded but the draft is missing, select **Actions > Release > Run workflow** on `main`. Enter the numeric run ID from the original CI run URL (`actions/runs/<id>`). Recovery requires a successful `main` push to the CI workflow, unexpired artifacts and an existing tag matching that run's commit. It does not rebuild, create a tag or replace an existing release.

## Runtime dependencies and notices in CI

| Distribution | Runtime inputs |
| :--- | :--- |
| Windows ZIP and setup | The pinned vcpkg checkout supplies TurboJPEG and its DLL dependencies, plus the runtime-loaded libheif and libde265. CI smoke-tests the installer with vcpkg off `PATH` and the HEIF override unset. It checks the installed decoder, notices, recipes and uninstall. The host may still need the Microsoft VC++ Redistributable. |
| macOS and Linux archives | The packagers build and bundle TurboJPEG, libheif, and libde265 from pinned, SHA-256-verified upstream sources, not from the runner's Homebrew or system packages. They audit relocated dependencies, run the launcher and HEIF probe, and reject an HEVC encoder. CI also extracts the archives and checks the launcher and notice files. macOS still needs compatible system frameworks; Linux needs a compatible glibc and graphics stack, and native file dialogs may need a desktop portal and backend. |
| Homebrew source install | Homebrew installs and manages `jpeg-turbo` and `libheif` separately. The formula fetches locked Cargo dependencies during installation, after Homebrew stages the workspace, then builds offline. The formula test is not the archive test; its dependencies are not copied into the archive. |

Every binary package includes `THIRD-PARTY-NOTICES.txt`, `CARGO-ABOUT-NOTICES.txt`, and `NATIVE-NOTICES.txt` alongside licence texts and corresponding LGPL decoder sources. The shared Rust collector uses target-filtered Cargo metadata and version-matched supplements. Before generating the separate `cargo-about` 0.9.3 report offline, the packagers fetch locked dependencies for all targets because `cargo-about` filters by target only after resolving workspace metadata. SQLite is compiled in and attributed as public domain. CI verifies package inputs and file presence; it does not resolve generic or missing Rust notices, prove licence compliance, or replace human review before redistribution.

## Windows installer and native source

Use the [Windows build setup](contribute.md#for-developers). Check out vcpkg revision `a7ec8170916d8c01ce1efc151de2b36aec45702b` (libjpeg-turbo 3.2.1, libheif 1.23.7 and libde265 1.1.3). Install `libheif[core,libde265]:x64-windows` without encoders. The packager rejects libheif versions below 1.23.7 or unrecognized versions. Keep the vcpkg downloads and port files with that installation. Put Python 3.9+ on `PATH` as `python` and install the pinned notice tool; neither is needed to run TurboCull.

```powershell
cargo install cargo-about --version 0.9.3 --locked --features cli
.\scripts\package-windows-installer.ps1 -Vcpkg $env:VCPKG_ROOT
```

Install [Inno Setup 6.4.3](https://github.com/jrsoftware/issrc/releases/tag/is-6_4_3), or select `ISCC.exe` with `-InnoSetup`. The EXE and ZIP share the same staged files, including replaceable decoder DLLs, licence and copyright notices, source archives, vcpkg recipes, patches, and build records. The packager checks source hashes and installed port inputs. Do not redistribute a ZIP made without `-IncludeDecoderSources`.

Windows and Unix use the same Rust notice collector, including version-matched supplements.
The ZIP and installer include `THIRD-PARTY-NOTICES.txt`, `CARGO-ABOUT-NOTICES.txt`, and
`NATIVE-NOTICES.txt`. The upstream `clipboard-win` Boost licence is included; review generic
Apache-2.0 fallbacks and crates without their own licence texts before distribution.

The unsigned installer requires administrator approval and installs for all users under `Program Files\TurboCull` by default. It adds a Start menu entry and offers a shared desktop shortcut (checked by default on a fresh install). Uninstall through **Installed apps**. It does not erase settings, photos, or decisions. Microsoft Visual C++ 2015–2022 Redistributable (x64) can still be required by bundled DLLs.

## macOS and Linux

The macOS [Homebrew formula](../Formula/turbocull.rb) builds the app from `main`. It uses Homebrew's separate `jpeg-turbo` and `libheif` packages. It does not ship a bottle, `.app`, or `.dmg`. An unsigned DMG would not remove macOS Gatekeeper checks on its app. A signed and notarized app is a separate release path. A formula bump action is not needed for `--HEAD`; a stable Homebrew install would first need a tagged source URL and an independently computed SHA-256 in the formula.

On Linux, the archive is built on GitHub's floating [`ubuntu-latest` x64 image](https://github.com/actions/runner-images#available-images) and does not require WSL. Check the archive's `BUILD-INFO.json` for the actual build OS and ABI requirements. An image update can raise the minimum supported runtime; do not assume the archive runs on older Ubuntu versions. It is not a `.deb`, `.rpm`, or AppImage. It is not verified on other distributions, older glibc releases, musl, or other architectures. To build from source, see [developer setup](contribute.md#for-developers).

### Build a local archive

Run the matching [macOS](../scripts/package-macos.sh) or [Linux](../scripts/package-linux.sh) script on the target OS and CPU. Install the normal build prerequisites, Python 3.9+, and `cargo-about` 0.9.3. The default kit supplies TurboJPEG and the HEIF decoder:

```sh
cargo install cargo-about --version 0.9.3 --locked --features cli
sh scripts/package-macos.sh  # macOS
sh scripts/package-linux.sh  # Linux
```

macOS needs `otool`, `install_name_tool`, and `codesign` from the Command Line Tools. Linux needs `ldd`, `patchelf`, `readelf`, and `getconf`. The default kit also needs `cmake`, `curl`, `tar`, a C/C++ toolchain, and `nasm` on x86. It downloads pinned, SHA-256-checked upstream sources and builds shared libjpeg-turbo 3.2.1, decoder-only libheif 1.23.7, and libde265 1.1.3 without installing system libraries. The TurboJPEG build uses upstream's in-tree libspng and zlib; their notices ship with the archive. This does not add PNG photo support to TurboCull. The kit and isolated Cargo build are cached under `dist/.native-kits/`. Cached inputs are rechecked before reuse; remove only the affected kit directory to rebuild a damaged kit or refresh it after an in-place toolchain update.

The scripts write `dist/turbocull-<version>-<rustc-host>.tar.gz` and a `.sha256` file. A successful build replaces the existing pair. The two files are not updated atomically; rerun packaging if publication is interrupted. Verify the checksum with `shasum -a 256 -c <archive>.sha256` from the directory containing both files. Extract the archive and run `./turbocull` from the extracted directory, not `turbocull-bin`. The launcher selects the bundled HEIF libraries and plugins.

macOS staging uses the system temporary directory (which `TMPDIR` can override); the final archive and checksum are prepared in `dist`. The packager moves the staged bundle before testing `--version`, `--check-settings`, and the HEIF decoder, with a temporary home and loader overrides removed. The HEIF probe checks decoder availability, not decoding a real photo.

Linux binaries use bundle-relative `$ORIGIN` RPATH entries. Packaging checks omit inherited `LD_*` settings; the launcher does not change `LD_LIBRARY_PATH` or clear runtime overrides such as `LD_PRELOAD`. The archive still relies on the target system's glibc and graphics stack.

On normal launch, the Linux launcher adds a per-user desktop entry if no matching entry exists. It uses `$XDG_DATA_HOME` or `~/.local/share`, needs no `sudo`, and points to the extracted folder and its PNG icon. It does not replace existing entries, so the entry can become stale if the folder moves. Installation errors are reported without preventing the app from starting. Wayland title decorations use Cantarell, whose notice ships with the archive.

Local Windows x64, macOS arm64 and Ubuntu 24.04 x64 packaging passes were reported. Those are separate from hosted CI runs. Clean-machine installation and full GUI verification remain separate release checks.

### Review native sources and notices

To use a custom reviewed kit, pass `--native-manifest /absolute/path/to/native.json`. The manifest uses schema `1` in [the packager](../scripts/package_notices.py). List every bundled non-system library with its exact build, licence texts, and source. The libheif record must name version 1.23.7 or later and match the actual decoder and source. The packager checks that the HEVC decoder loads and that no HEVC encoder is available. An LGPL record also needs corresponding source with patches and build instructions. Keep custom inputs out of tracked source. Do not mark a record reviewed until you have checked those inputs.

The archive includes `LICENSES/`, `SOURCES/`, `NATIVE-NOTICES.txt`, `THIRD-PARTY-NOTICES.txt`, `CARGO-ABOUT-NOTICES.txt`, and `BUILD-INFO.json`. Native licence filenames identify the library and version; the native index links to licence texts and sources. `BUILD-INFO.json` records the target ABI requirements and dependency inventory. Review those files and the supplemental [crate notices](../scripts/crate-notices/crate-notices.json). The Rust reports flag missing texts and generic licence fallbacks; neither proves attribution is complete. An override may be supplied in the native manifest's `crate_notices` map or via `--crate-notices /absolute/path/to/crate-notices.json`, not both. Review unresolved notices and verify redistribution requirements before publishing any archive.

## Before publishing

1. Review the commit, tags, and archives for private files and credentials. Do not push old refs from the private repository.
2. Verify checksums and third-party notices. Where applicable, check that the corresponding source matches the shipped DLLs.
3. Install on clean target machines. Open disposable photos, check a JPEG and an HEIF preview, and verify decisions survive restart.
4. Test upgrade and uninstall. Record any platform or device you did not test.
5. Before publishing the unsigned Windows installer, capture the actual SmartScreen prompt on a clean Windows system. Remove private names before adding screenshots to the README. Do not bypass an organization's security policy.
   On a mixed-DPI display setup, verify that the desktop shortcut checkbox is fully visible and checked on a fresh install. Verify that leaving it checked creates the shared shortcut and that clearing it skips the shortcut on a fresh install.
