# Contributing to TurboCull

<!-- TOC:BEGIN -->
<details>
<summary>Table of Contents</summary>

- [For Developers](#for-developers)
  - [Local checks](#local-checks)
  - [Pushes, CI, and tags](#pushes-ci-and-tags)
  - [Test on a GitHub-hosted runner](#test-on-a-github-hosted-runner)
  - [Profiling](#profiling)
  - [Manual regression checks](#manual-regression-checks)
- [For Users](#for-users)

</details>
<!-- TOC:END -->

## For Developers

Install [rustup](https://rustup.rs/). Cargo selects Rust, rustfmt, and Clippy from the [pinned toolchain](../rust-toolchain.toml). SQLite is built from source, so you need a C compiler. TurboJPEG is a native build and runtime dependency.

| Platform | Native prerequisites |
| :--- | :--- |
| Windows x64 | Visual Studio Build Tools with Desktop development with C++. Install `libjpeg-turbo[turbojpeg]:x64-windows` and `pkgconf:x64-windows` with [vcpkg](https://github.com/microsoft/vcpkg) at the [release guide's pinned revision](release.md#windows-installer-and-native-source). For HEIF pixels, also install `libheif[core,libde265]:x64-windows` from that revision without the default encoder features. |
| macOS | Xcode Command Line Tools (`xcode-select --install`), then `brew install jpeg-turbo pkgconf libheif`. |
| Ubuntu 24.04 | `sudo apt install build-essential pkg-config libssl-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libheif1`. Install TurboJPEG 3.x separately as described below. |

On Windows, set the following in PowerShell, with `VCPKG_ROOT` pointing to your vcpkg checkout:

```powershell
$triplet = Join-Path $env:VCPKG_ROOT 'installed\x64-windows'
$env:PKG_CONFIG = "$triplet\tools\pkgconf\pkgconf.exe"
$env:PKG_CONFIG_PATH = "$triplet\lib\pkgconfig"
$env:Path = "$triplet\bin;$env:Path"
& $env:PKG_CONFIG --modversion libturbojpeg
```

Set these in each build terminal. Use `;` between search paths, not `:`; keep the vcpkg `bin` directory on `PATH` when running tests or the app so Windows can load `turbojpeg.dll`. If you installed the HEIF decoder, set `$env:TURBOCULL_LIBHEIF = "$triplet\bin\heif.dll"` for the runtime probe below.

On macOS, set `PKG_CONFIG_PATH="$(brew --prefix jpeg-turbo)/lib/pkgconfig"`.
Set `TURBOCULL_LIBHEIF="$(brew --prefix libheif)/lib/libheif.dylib"` for HEIF decoding.
Export both variables before you run Cargo.

On Linux, check `pkg-config --modversion libturbojpeg` before building: the build needs TurboJPEG 3.0 or later,
and Ubuntu 24.04's `libturbojpeg0-dev` provides 2.1.5. Install a newer upstream TurboJPEG or use the
[archive builder's pinned native kit](release.md#build-a-local-archive). For a separate installation,
point `PKG_CONFIG_PATH` at its `lib/pkgconfig` or `lib64/pkgconfig` directory and make the matching
shared library available to the runtime loader. Native file dialogs need `xdg-desktop-portal`
and a matching backend, such as `xdg-desktop-portal-gtk` or `xdg-desktop-portal-kde`.
These instructions are for native Linux and do not require WSL.

```text
cargo build --locked --workspace
cargo run --locked -p turbocull_egui --bin turbocull
cargo test --locked --workspace --all-targets --all-features
```

HEIF does not need a decoder when you build. At runtime, TurboCull checks `TURBOCULL_LIBHEIF`,
the executable folder, and the system search path. If no compatible library loads, HEIF photos
can still be listed and rated, but their pixels are not available.

### Local checks

[.gitattributes](../.gitattributes) keeps text LF across platforms except Windows batch files, which use CRLF. Run the smallest relevant test while developing. For example, these commands cover preview lanes, settings compatibility, and the pinned viewer, respectively:

```sh
cargo test --locked -p turbocull_egui --test preview_lanes
cargo test --locked -p turbocull_egui --test settings_startup
cargo test --locked -p turbocull_egui --bin turbocull --all-features pinned
```

For a broader check:

```sh
cargo fmt --all -- --check
cargo test --locked --workspace --all-targets --all-features --no-fail-fast
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo clippy --locked --workspace --all-targets -- -D warnings
python scripts/doc_toc.py --check
```

Run both Clippy commands: the first covers fault-injection and profiling code, and the second covers the default feature set. Do not enable either feature when building release packages. Run `python scripts/doc_toc.py` after adding or changing documentation headings.

For script changes, run the relevant tests on the matching platform:

- **Windows:** `python -m unittest scripts.test_doc_toc scripts.test_package_windows scripts.test_correlate_pinned_present`
- **Linux or WSL:** `python3 -m unittest discover -s scripts`, as in CI. The Unix packaging tests rely on Unix file locking and symlinks.

On Linux, run permission tests as a normal user (`id -u` should not return `0`). Root with DAC override can write files that a normal user cannot, invalidating the read-only database fallback test.

If a runtime HEIF library is configured, run this probe. It checks version and invalid-file handling, not real photo decoding:

```sh
cargo test --locked -p turbocull_egui --lib heif_decoder::tests::the_installed_library_reports_its_version_and_refuses_files_that_are_not_heif -- --ignored --exact
```

Before adding a dependency or fixture, review provenance, transitive licences, and redistribution obligations. Use synthetic fixtures for automated tests; do not commit private photos, sidecars, databases, or logs.

### Pushes, CI, and tags

Push a branch and open a pull request to run the [CI workflow](../.github/workflows/ci.yml). Pull requests and pushes to `main` limited to Markdown and Pages files (`website/`, `.github/social-preview.png`, or `.github/workflows/pages.yml`) run the Markdown table-of-contents check but skip platform tests, packaging, and draft releases. Pages changes pushed to `main` still deploy through the [Publish website workflow](../.github/workflows/pages.yml). Changes that include any other file and manual CI runs run the full matrix after the documentation check. Ordinary pushes to other branches do not trigger this workflow on their own.

The full matrix runs workspace tests on Windows x64, macOS Apple Silicon, `ubuntu-latest` x64, and Ubuntu 24.04 x64 without requiring a tag or release settings. `ubuntu-latest` also runs formatting, Clippy, and packaging-helper checks. The 24.04 job tests from source, not the Linux release archive. The other three jobs build and smoke-test packages, and the macOS job also checks the Homebrew formula. Ignored tests needing private photos, a native graphics adapter, or a mounted volume are not part of the gate.

CI keeps the normal parallel test runner, prints panic backtraces, and lets other test targets and platforms finish after a failure. It does not retry tests automatically. For an intermittent failure, keep the failing job's logs, then repeat the named test on the same OS both on its own and under full-suite load. Compare with `-- --test-threads=1` to diagnose interference, not as a CI workaround. Use isolated temp directories, explicit worker signals or barriers, and bounded waits instead of assuming wall-clock ordering or relying on fixed sleeps.

For a release, enable [draft creation](release.md#build-and-draft-releases) and merge the reviewed workspace version bump and `Cargo.lock` into `main`. Do not push a tag. After CI passes, the release workflow tags the tested commit for an untagged version and drafts a release from that run's packages. Review and publish it manually. Homebrew `--HEAD` tracks public `main`, not the tag.

### Test on a GitHub-hosted runner

For routine testing, open **Actions > CI > Run workflow**, select a branch, and start the run. The jobs run the test suites and upload packages with checksums under **Artifacts** without creating a release. For the exact published build, use the assets and checksums from [Releases](https://github.com/ratdon/TurboCull/releases); a new run or a Homebrew `--HEAD` install is not the published build.

There is no SSH login to a normal or completed GitHub-hosted job. If a maintainer needs an interactive shell, use a temporary, trusted debug branch and adapt the existing **CI** workflow (GitHub requires the dispatchable workflow to exist on the default branch). Keep the debug job read-only, with no secrets and checkout credentials disabled. After dependency setup, add a reviewed, commit-pinned [action-tmate](https://github.com/mxschmitt/action-tmate) step guarded by `if: github.event_name == 'workflow_dispatch'`, with `limit-access-to-actor: true` and a short step timeout. Do not merge the step into `main`. The [public tmate relay was shut down](https://github.com/mxschmitt/action-tmate#readme); this requires a trusted [private relay and verified host fingerprints](https://github.com/mxschmitt/action-tmate#use-your-own-tmate-servers).

1. Register an SSH public key on your GitHub account, dispatch the temporary workflow, and open the live debug step's log. Run the SSH command shown there from your terminal with the matching private key. Do not share the session details.
2. From the checkout, rerun the [local test commands](#local-checks) with the workflow's dependency setup, or fetch the published package and verify its checksum before running `--version` and `--check-settings`. To test a formula change, use the CI workflow's **Build and test the Homebrew formula from this commit** step; its temporary tap tells Homebrew to clone the checked-out revision from a local Git URL.
3. Exit the session and end the debug run. SSH is useful for shell checks, not a substitute for a desktop session. Use a Mac or Linux desktop VM you control for GUI checks rather than exposing VNC from a hosted runner.

### Profiling

The [README's scan measurement](../readme.md#performance) is a historical headless result, not a CI threshold. The navigation harness can use your own disposable RAW folder by setting `TURBOCULL_PROFILE_FOLDER` before running it:

```sh
cargo test --locked --release -p turbocull_egui --features profiling --bin turbocull profile_navigation_on_samples -- --ignored --nocapture
```

The report goes to `target/profile/navigation.md` unless you set `TURBOCULL_PROFILE_ROOT`. It does not measure GPU presentation latency. Run several times and record the build, machine, photo mix, storage, cache state, and viewport. Do not upload photos or unredacted reports. The `profile_stages` harness requires a local sample set not shipped with this repository.

For a native fullscreen Pin run, set `TURBOCULL_PROFILE_FOLDER` to a disposable photo folder and run:

```sh
cargo test --locked --release -p turbocull_egui --features profiling --bin turbocull profile_pinned_native_five_slots -- --ignored --nocapture
```

This requires a native window and graphics adapter. On Windows, `python scripts/correlate_pinned_present.py probe.log presentmon.csv` correlates a local probe log with a PresentMon capture. Keep both inputs out of the repository.

### Manual regression checks

- In fullscreen, enable Pin, step to a different-sized photo, adjust the framing, and revisit the first photo. Check that a cache miss shows **Loading full preview**, unpinning leaves the current view alone, and opening another folder clears Pin.
- With Pin on and off, tap and hold previous/next through loading. Check that loading taps are ignored, holds wait for a draw, and a preview error stops a hold but still allows a fresh tap.
- Try `1000`, `999`, and `0` ms for **Sharper image after**; only the last two should show the timing warning. Try 5 and 15 requested cache slots with a mix of JPEG, HEIF and RAW. Check that memory pressure can reduce the effective count without changing the saved setting.
- With automatic and manual groups in a disposable folder, clear the selection and choose **Ungroup Bursts**. Reopen the folder to check that only the automatic, unedited groups were removed.
- Clear **Folder name**, select **Full res**, and export a disposable RAW into a separate target at JPEG quality 60. Check the output path, oriented dimensions and unchanged source hash. Repeat with **Ask** to check the collision prompt. Check that both states of **Full res** fit at 75, 100, 150 and 200 percent text size and that the help splitter is still draggable.

## For Users

See the [installation options](../readme.md#installation). Start with copies of your photos.

1. Select **File > Open Folder** or choose a folder in the tree.
2. Open **Help > Getting Started** for a tour with your current shortcuts. Clear the selection to rate only the displayed photo.
3. Use the toolbar to sort, filter, or group photos. **XMP** follows **Group**. The status bar shows the folder name before the photo count. Select the photos you want before you run a file job.
4. Use **Help > What TurboCull Saves Where** to find settings, decisions, and logs. A writable photo folder can contain `.turbocull.db`. When **Open folders read-only** is on, decisions stay on this computer until you sync.
5. Select **Help > Report a Bug** to open the GitHub form in your default browser. To include diagnostics, use **Help > Copy Diagnostic Info**. Remove private names and paths before pasting.

**Rotate** (`]` by default) saves an eligible JPEG without an EXIF Orientation tag losslessly in place. Other photos rotate on screen only. **Scan Photos** defaults to `Cmd+R` on macOS and `F5` elsewhere; saved shortcuts take precedence. **Settings > Touchscreen > Touchscreen controls** enables tap targets and pinch-to-zoom; this has not been checked on a real touchscreen.

Use **Tools > File operations** for a whole-folder copy, move, or rename outside the current culling selection. Pending photo identity reviews are different from sync conflicts: use **Same Photo** only if the current file should keep the earlier decision, or **New Occupant** to archive that decision and start unrated. The bulk actions cover every pending review, not just the visible page; cancelling preserves completed choices.

If a file manager leaves renamed `.turbocull.db` copies after a copy or move, a complete writable scan with photos merges decisions for verified matches in the folder. The report shows conflicts and the number of missing photo paths. **Cancel** keeps the renamed copies; it does not undo the merge. **Delete renamed databases** is offered only when safe. **Clean up missing rows** starts unchecked; selecting it removes confirmed missing rows and is required to delete copies that still contain them. Conflicts and unmerged recovery or XMP ownership records keep the copies. Read-only and incomplete scans do not merge them.

To export just the selected photos, select them in the grid, open **Convert Folder to JPEG**,
and check **Convert only selected images**. Select a destination before starting the job.
Selected JPEG and HEIF files are included even when the folder also contains RAWs.
Leave the option off to convert the whole folder using the usual RAW-first rules.
Check **Full res** to keep the oriented embedded preview or source dimensions up to the JPEG limit.
The **Size** fields no longer apply, but JPEG quality still does. Leave **Folder name** blank
to write directly to the chosen destination with the usual collision checks. Originals are unchanged.

In fullscreen, right-click the photo, choose **Pin Zoom and Pan**, and confirm **Enable Pin**
to carry the latest framing between photos in that folder. A cache miss shows **Loading full preview**;
a failed full preview shows an error rather than substituting a smaller image. Unpinning leaves the
current photo alone, and opening another folder resets Pin and uses the configured initial view.
Under **Settings > Advanced > Photo viewer**, set **Sharper image after** to `0` to request detail
immediately when eligible. Values below 1,000 ms warn that culling may slow and the sharper image may
arrive later. No dwell upgrade occurs while skimming or at fit in medium-only mode. The former
always-load-full-resolution setting has been removed.

Under the same settings page, **Pinned zoom cache slots** requests 5–15 slots (default 5), including
the displayed photo. Right-click a full-preview photo in the viewer to see the effective and requested
counts. The effective count can fall below 5 without changing the saved setting.

Settings schema 24 preserves recognized settings from older or newer versions, ignores obsolete or
unknown fields, and fills in missing settings with defaults. Loading does not rewrite the file.
Invalid settings are reported rather than silently replaced. A new default shortcut that conflicts
with a saved binding is left unbound and reported under **Tools > Problems**.

Use **Group > Ungroup Bursts** to remove automatic burst groups in the open folder, regardless of
the current selection or filter. Manual groups and burst groups edited by hand are left alone.

Uninstalling the app does not remove photo folders or decision databases. Back up these files before deleting them yourself.

On Linux, Mesa EGL or Zink warnings in a terminal do not by themselves mean TurboCull failed.
If Vulkan works on your system, `WGPU_BACKEND=vulkan ./turbocull` selects it for that launch only.
If resizing the window under Wayland crashes and X11 is available (`DISPLAY` is set), try
`env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET WGPU_BACKEND=vulkan ./turbocull` from the archive directory.
This workaround opened the window in one Ubuntu WSL2 test; it does not verify resizing or broader GUI behavior.
