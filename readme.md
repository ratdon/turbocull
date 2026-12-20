# TurboCull — Free, Open-Source Photo Culling Software

<!-- TOC:BEGIN -->
<details>
<summary>Table of Contents</summary>

- [Screenshots](#screenshots)
- [Highlights](#highlights)
- [Supported photos](#supported-photos)
- [Downloads](#downloads)
- [Installation](#installation)
  - [Windows x64](#windows-x64)
  - [macOS Apple Silicon](#macos-apple-silicon)
  - [Linux x64](#linux-x64)
  - [From source (all platforms)](#from-source-all-platforms)
  - [What's in the box](#whats-in-the-box)
- [Getting started](#getting-started)
- [FAQ](#faq)
- [Common settings](#common-settings)
- [Performance](#performance)
- [Status](#status)
- [Limitations](#limitations)
- [Safety principles](#safety-principles)
- [Documentation](#documentation)
- [Contributing](#contributing)
- [Licence](#licence)
- [Authors](#authors)

</details>
<!-- TOC:END -->

<div align="center">

**Find the keepers in your next burst.**

[![CI](https://github.com/ratdon/TurboCull/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ratdon/TurboCull/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/ratdon/turbocull?label=release)](https://github.com/ratdon/turbocull/releases/latest)
[![Licence](https://img.shields.io/badge/licence-Unlicense%20%7C%20MIT%20%7C%20Apache--2.0-blue)](#licence)
[![Made with Rust](https://img.shields.io/badge/made%20with-Rust-b7410e?logo=rust&logoColor=white)](https://www.rust-lang.org/)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-6c757d)

[Download](https://github.com/ratdon/turbocull/releases/latest) · [Screenshots](#screenshots) · [Getting started](#getting-started) · [Supported photos](#supported-photos) · [FAQ](#faq) · [Documentation](#documentation)

</div>

---

**You choose the keepers.** TurboCull is for manual photo culling. It doesn't use AI to rate photos or automatically decide which shots to keep.

TurboCull helps you sort RAW, JPEG and HEIF photos on Windows, macOS and Linux. Open a folder, group shots by burst, check focus and mark your keepers with keyboard shortcuts. You can do it all offline, without a subscription or a catalogue import.

For fast RAW browsing, TurboCull shows the JPEG previews your camera embedded in each file instead of developing the sensor data. It saves star ratings and **Keep** flags locally before reporting success. You can also export those decisions to XMP sidecars.

TurboCull is written in Rust with an [egui](https://github.com/emilk/egui) desktop interface and a headless core. Mobile apps are not part of desktop v1.

## Screenshots

[![A collapsed group of five burst shots beside a woodpecker preview](website/images/burst-grid.jpg)](website/images/full/burst-grid.jpg)

These screenshots show embedded RAW previews. Select an image to see it at full resolution.

| Individual shots with ratings and Keep flags | Fullscreen detail | Focus peaking and luma histogram |
| --- | --- | --- |
| [![Ungrouped thumbnail grid](website/images/non-burst-grid.jpg)](website/images/full/non-burst-grid.jpg) | [![Close-up of the woodpecker's feathers](website/images/sharpness-normal.jpg)](website/images/full/sharpness-normal.jpg) | [![Red highlights on the same bird's feathers](website/images/sharpness-focus-peak.jpg)](website/images/full/sharpness-focus-peak.jpg) |

## Highlights

- 🚀 **RAW browsing at JPEG speed.** Embedded previews instead of slow sensor-data develops. See [Performance](#performance) for a measured scan.
- ⭐ **Cull with intent.** Rate 0 to 5 stars, mark Keep, then sort, filter and group — manually or by burst. Apply decisions to one photo or a whole selection.
- 🔍 **Inspect everything.** Thumbnail grid, fullscreen and a separate preview window, zoom and pan, focus peaking, and a luma histogram. RAW analysis uses preview pixels, not sensor data.
- 📌 **Keep your framing.** Pin zoom and pan in fullscreen to carry framing between photos in the same folder. Previous/next waits for the selected preview to draw, so holding a navigation key does not skip unseen photos.
- 🧳 **Decisions that travel.** A per-folder SQLite database, or local storage for read-only folders. Import or export star ratings and the Keep flag with XMP sidecars.
- 📦 **Ship the keepers.** Copy, move and rename with templates and companion-file handling, or export a folder or selection to sRGB JPEGs without modifying the originals.
- 🛡️ **Your originals are safe.** TurboCull has no delete command — it never deletes source photos, by design.

See the [usage notes](docs/contribute.md#for-users) for controls and workflows, and [Status](#status) for what's been tested by hand.

## Supported photos

Extensions are case-insensitive:

| Format | Extensions | What TurboCull displays |
| :--- | :--- | :--- |
| Camera RAW | `3fr`, `ari`, `arq`, `arw`, `bay`, `cap`, `cr2`, `cr3`, `crw`, `cs1`, `dcr`, `dcs`, `dng`, `drf`, `eip`, `erf`, `fff`, `gpr`, `iiq`, `k25`, `kdc`, `mdc`, `mef`, `mos`, `mrw`, `nef`, `nrw`, `orf`, `ori`, `pef`, `ptx`, `pxn`, `raf`, `raw`, `rw2`, `rwl`, `sr2`, `srf`, `srw` | An embedded JPEG, if usable. The extension alone does not guarantee a preview. |
| JPEG | `jpg`, `jpeg` | The image itself. |
| HEIF | `hif`, `heic`, `heif` | The image itself if a compatible runtime decoder is available. |

TurboCull uses an embedded thumbnail or preview sized for the current view when available. Standalone JPEG and HEIF images are decoded from the image itself, so they can be slower to load than RAW previews, depending on their dimensions and detail. RAWs without a usable preview and HEIFs without a compatible decoder can still be listed and rated. PNG, TIFF and other formats not listed above are not supported as photos.

## Downloads

| Platform | Download | Checksum |
| :--- | :--- | :--- |
| Windows x64 | [Installer (.exe)](https://github.com/ratdon/turbocull/releases/latest/download/turbocull-windows-x64-setup.exe) | [SHA-256](https://github.com/ratdon/turbocull/releases/latest/download/turbocull-windows-x64-setup.exe.sha256) |
| | [Portable (.zip)](https://github.com/ratdon/turbocull/releases/latest/download/turbocull-windows-x64.zip) | [SHA-256](https://github.com/ratdon/turbocull/releases/latest/download/turbocull-windows-x64.zip.sha256) |
| macOS Apple Silicon | [Portable (.tar.gz)](https://github.com/ratdon/turbocull/releases/latest/download/turbocull-aarch64-apple-darwin.tar.gz) | [SHA-256](https://github.com/ratdon/turbocull/releases/latest/download/turbocull-aarch64-apple-darwin.tar.gz.sha256) |
| Linux x64 | [Portable (.tar.gz)](https://github.com/ratdon/turbocull/releases/latest/download/turbocull-x86_64-unknown-linux-gnu.tar.gz) | [SHA-256](https://github.com/ratdon/turbocull/releases/latest/download/turbocull-x86_64-unknown-linux-gnu.tar.gz.sha256) |
| 📦 Source code | [ZIP and TAR.GZ archives](https://github.com/ratdon/turbocull/releases/latest#source-code) | — |

## Installation

Choose a package from [Downloads](#downloads), or open [Releases](https://github.com/ratdon/TurboCull/releases) for other versions. The **Source code** archives are for [building from source](#from-source-all-platforms), not ready-to-run apps.

Two things apply to every download:

- **Verify the checksum.** Download the file with the same package name plus `.sha256` and compare its contents with the package's SHA-256 before running anything.
- **Builds are unsigned.** Release binaries are not signed or notarized, so your OS may warn about them. **Prefer building from source if you want to avoid warnings about downloaded unsigned builds.**

### Windows x64

- **Installer:** Run `turbocull-windows-x64-setup.exe` as an administrator to install for all users. Setup defaults to `Program Files\TurboCull` and offers an optional desktop shortcut.
- **Portable ZIP:** Extract all files from `turbocull-windows-x64.zip` and launch `TurboCull.exe`.

If TurboCull fails to start, install the [Microsoft Visual C++ Redistributable (x64)](https://aka.ms/vs/17/release/vc_redist.x64.exe) — the native DLLs can require it.

> [!NOTE]
> Because the builds are unsigned, SmartScreen may warn or block installation. Choose **Don't run** if you can't verify the official release and checksum or if your organization's policy blocks installation.

<details>
<summary>Windows SmartScreen: "Windows protected your PC"</summary>

Select **More info** to check the installer name. Windows lists the unsigned installer as **Unknown publisher**.

| Initial warning | Installer details |
| --- | --- |
| ![SmartScreen highlighting More info](website/images/windows-unsigned-warning/1.jpg) | ![SmartScreen showing the TurboCull installer, Unknown publisher, Run anyway and Don't run](website/images/windows-unsigned-warning/2.jpg) |

</details>

### macOS Apple Silicon

**Portable archive:** Download `turbocull-aarch64-apple-darwin.tar.gz`, extract the entire archive, and run `./turbocull` in Terminal from the extracted folder. No signed or notarized app or DMG is provided.

**Homebrew (build from source):** The formula compiles TurboCull on your Mac, avoiding the usual Gatekeeper warning for a quarantined unsigned download. It builds from `main` rather than a release and installs `jpeg-turbo` and `libheif` separately:

```sh
brew tap ratdon/turbocull https://github.com/ratdon/TurboCull.git
brew trust --formula ratdon/turbocull/turbocull
brew install --HEAD ratdon/turbocull/turbocull
turbocull
```

### Linux x64

**Portable archive:** Download `turbocull-x86_64-unknown-linux-gnu.tar.gz`, extract the entire archive, and run `./turbocull` from the extracted folder — not `turbocull-bin`.

The archive needs a compatible system runtime and graphics stack. On older Ubuntu versions, you may need to [build from source](#from-source-all-platforms).

### From source (all platforms)

Install [rustup](https://rustup.rs/) and the native prerequisites for your platform (a C compiler, TurboJPEG, and optionally libheif — see the [developer setup](docs/contribute.md#for-developers) for the per-platform list and environment variables), then:

```sh
cargo build --locked --workspace
cargo run --locked -p turbocull_egui --bin turbocull
```

Source builds avoid the unsigned-download warnings, but are themselves not signed or notarized.

### What's in the box

The release packages bundle TurboJPEG, libheif, and the libde265 HEVC decoder, so you do not need to install those separately. They also include third-party notices and licence texts. OS requirements still apply; see the [release guide](docs/release.md#runtime-dependencies-and-notices-in-ci).

## Getting started

Three steps to your first cull:

1. Use **File > Open Folder** to open a folder of disposable photo copies. TurboCull does not scan subfolders.
2. Open **Help > Getting Started** for a tour of browsing, rating and marking photos Keep. It shows your current keyboard shortcuts.
3. Clear any selection before rating just the displayed photo. Otherwise, a rating applies to every selected photo.

> [!CAUTION]
> **Never overwrite `.turbocull.db`.** Do not delete it or its renamed copies by hand. These files can hold star ratings and **Keep** marks that are not saved anywhere else. Copying only the photos can leave those decisions behind.
>
> Prefer **Tools > Copy** or **Tools > Move** in TurboCull to carry decisions with the photos. If you use Finder, File Explorer, or another file manager, close TurboCull in both folders first. If both folders contain `.turbocull.db`, choose **Keep Both** or **Rename**, not **Replace**. If neither option is available, skip the overwrite and copy the incoming database under a separate, unused name such as `.turbocull (1).db`, leaving the destination's `.turbocull.db` untouched. If a database still has a `-wal` file, use TurboCull's tools instead of copying the database by hand.
>
> A complete scan of the writable destination folder can merge decisions from recognised copies for verified matching photos. Review the report before choosing **Delete renamed databases**, if offered. **Cancel** keeps the copies without undoing the merge. See the [usage notes](docs/contribute.md#for-users) for conflicts and missing photos.
>
> **Clearing a group decision is not undo.** Whole-group edits apply even to members hidden by filters. TurboCull asks before setting or clearing mixed ratings, or toggling Keep in a group with both kept and unkept photos. No confirmation is needed when every member shares the same value for the field being edited.

See the [usage notes](docs/contribute.md#for-users) for saved data and troubleshooting.

## FAQ

**Can TurboCull automatically cull my photos with AI?**

No. AI can mistake intentional motion blur for a missed shot or overlook the composition you had in mind. TurboCull groups bursts and helps you check focus, but you decide which frames to rate and keep.

**Is TurboCull free, and can I use it offline?**

Yes. TurboCull is [open source](#licence). Once installed, you can review local photos without an internet connection or a cloud upload.

**How do I pick the sharpest photo in a burst?**

Group the burst, zoom in on a detail such as an eye and pin the framing in fullscreen. Step through the shots with focus peaking enabled. You choose the keeper manually. For RAW files, peaking shows edges in the embedded preview, not the sensor data.

**Can I view Sony ARW, Canon CR3, Nikon NEF and HEIC files?**

ARW, CR3 and NEF files need a usable embedded JPEG. HEIC needs a compatible decoder. See [supported photos](#supported-photos) for the full list and [testing status](#status) for real-camera coverage.

**Can I cull before importing into Lightroom?**

Yes. Open the folder directly in TurboCull. You can export ratings and **Keep** flags to XMP sidecars, but Lightroom compatibility has not been verified. Test with copies before relying on the transfer.

**Does rating a photo change or delete the original?**

No. Ratings and **Keep** flags are stored separately. TurboCull has no delete command. Explicit actions such as moving, renaming or rotating a JPEG can change files or their locations. See [safety principles](#safety-principles).

## Common settings

A few settings pull a lot of weight:

| Setting | What to use it for |
| :--- | :--- |
| **Settings > Advanced > Performance > Graphics adapter** | Leave **Power saving** on by default. Choose **High performance** to prefer a higher-performance adapter, then restart TurboCull. This does not select a graphics API. |
| **Settings > Advanced > Photo viewer > Pinned zoom cache slots** | Request 5–15 full-detail slots (default 5), counting the displayed photo. TurboCull may use fewer to stay within the available memory budget. |
| **Settings > Rating and culling > Auto-advance** | Move to the next photo after rating or toggling Keep on the displayed photo. |
| **Settings > Text and icons** | Change interface text and icon sizes separately. Change thumbnail size under **Thumbnails**. |
| **Settings > Advanced > Folders and files > Open folders read-only** | Keep culling decisions on this computer when opening folders instead of writing them directly to the folder database. |

## Performance

Culling should feel instant. One honest, real-world measurement so far:

On Windows 11 with an Intel i7-11800H and an internal SSD, a headless first scan of 2,004 RAW files took **4.4-4.5 seconds** in two runs. The test used copies of six photos, a fresh database, and a warm filesystem cache. It measured scanning, not time to display or decode every preview.

That workload has not been measured on macOS, Linux, or other hardware.

JPEG, HEIF and pinned RAW previews can load ahead into a bounded memory cache. TurboCull gives the displayed photo priority and reduces prefetch under memory or CPU pressure. Cache misses and decoding speed still depend on photo size, encoding, and hardware.

## Status

TurboCull is in alpha. [Releases](https://github.com/ratdon/TurboCull/releases) include desktop packages for all three platforms. Hands-on testing is still limited:

| Item | State |
| :--- | :--- |
| Desktop testing | Tested on Windows 11. Partial hands-on checks on macOS 26.7.2 covered JPEG and ARW loading, filtering, sorting, rating, Keep, and whole-folder and selected JPEG conversion. Basic operation was reported on Ubuntu 24.04; Other OS versions and Linux distributions have not been tested by hand. |
| Packages | Unsigned Windows x64 setup and ZIP, macOS arm64 archive, and Linux x64 archive built on GitHub's `ubuntu-latest` image. Homebrew and source builds are also available. |
| Camera coverage | Real RAW testing is limited to Sony ILCE-1. Other common RAW formats use an embedded JPEG preview and have synthetic tests only. A RAW without a usable preview cannot be shown. |
| Editor compatibility | XMP sidecars are not yet checked in Lightroom or other editors. |
| CI | The [CI workflow](.github/workflows/ci.yml) runs workspace tests on pull requests and pushes to `main` for Windows x64, macOS Apple Silicon, and two Linux runners. Ubuntu 24.04 tests from source; the other runners also build and smoke-test packages. |

Local builds have opened HEIF photos with the bundled libheif decoder on Windows, macOS, and Ubuntu 24.04.

## Limitations

No surprises — here's what TurboCull deliberately doesn't do (yet):

- **No colour labels.** TurboCull has three states per photo: star rating, Keep, unflagged. It does not read, write or show colour labels (`xmp:Label`, Lightroom/Bridge labels, digiKam pick colours). It leaves those fields unchanged in sidecars.
- **A rating of `-1` (rejected by another application) is not stored.** TurboCull leaves that value unchanged.
- **No RAW decoding.** RAW fallback is planned but not yet supported. Photos without a usable embedded preview are listed, not developed.
- **Name-matched photos.** A photo without capture time or camera model is matched by file name. A different photo saved later under the same name keeps the earlier decision until you review it.
- **No GPU JPEG decoder.** See [JPEG decoding backends](docs/design-doc.md#55-jpeg-decoding-backends).
- **No delete command.** TurboCull never deletes source photos.

## Safety principles

A culling tool gets one chance with your photos. These are the rules TurboCull is built on:

- Culling decisions do not edit the source image. An explicit Rotate saves eligible JPEGs losslessly. Names, folders and sidecars change only through explicit commands.
- A decision is committed to SQLite (the folder database, or this computer's copy for a read-only folder) before the app reports it saved.
- A rating applies only to the displayed, verified photo or to the explicit selection.
- A failed or refused sync never discards locally committed decisions. Read-only, conflicting, unrelated or live databases are refused.
- Publication of the folder database never overwrites blindly. WAL-active SQLite (write-ahead log) is backed up through the SQLite API.
- Multi-file jobs are journalled before any file changes. A move removes the source only after the destination files and decisions are durable.
- Photo identity uses a metadata/path key. That key is matching evidence, not proof of identity. A changed or ambiguous key never inherits another file's decisions silently; the user chooses **Same Photo** or **New Occupant**. A copy or move asks before it uses a name held by a photo it cannot confidently match.
- Ambiguous evidence fails closed and keeps both states.

## Documentation

Want to go deeper?

| Document | Contents |
| :--- | :--- |
| [Design specification](docs/design-doc.md) | Product behaviour, safety rules, and technical contracts. |
| [Contributor guide](docs/contribute.md) | Developer setup, CI, profiling, and user workflows. |
| [Architecture](docs/architecture.md) | Short design overview with links to the full specification. |
| [Release guide](docs/release.md) | Packaging, licensing, and checks before publishing. |
| [Agent instructions](AGENTS.md) | Working rules for contributors and coding agents. |

## Contributing

Bug reports, pull requests, and real-camera test results are all welcome! Follow [AGENTS.md](AGENTS.md). Add tests for changed behaviour. Use synthetic fixtures and leave private photo data out of reports and commits.

To report a problem, open the [bug report form](https://github.com/ratdon/TurboCull/issues/new?template=bug_report.yml).

## Licence

TurboCull is licensed under any one of these licences, at your option:

- [The Unlicense](UNLICENSE) (public-domain dedication)
- [MIT licence](LICENSE-MIT)
- [Apache License 2.0](LICENSE-APACHE)

The SPDX expression is `Unlicense OR MIT OR Apache-2.0`. Third-party components keep their own licences and notices.

## Authors

- Author: ratdon
- Co-authors: Claude Opus, GPT Astra, GPT Sol, GPT Terra, Nvidia Nemotron
- Special thanks: Space Bunny
