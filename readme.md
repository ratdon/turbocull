# TurboCull

<!-- TOC:BEGIN -->
<details>
<summary>Table of Contents</summary>

- [Supported photos](#supported-photos)
- [Status](#status)
- [Installation](#installation)
- [Getting started](#getting-started)
- [Common settings](#common-settings)
- [Features](#features)
- [Performance](#performance)
- [Limitations](#limitations)
- [Safety principles](#safety-principles)
- [Documentation](#documentation)
- [Contributing](#contributing)
- [Licence](#licence)
- [Authors](#authors)

</details>
<!-- TOC:END -->

TurboCull is a desktop photo culler for camera RAW, JPEG and HEIF files. It speeds up RAW browsing by showing embedded JPEG previews instead of developing sensor data. It records star ratings and a Keep flag and keeps those decisions durable and portable. It is written in Rust with an [egui](https://github.com/emilk/egui) user interface.

Targets: Windows, macOS and Linux desktop. The Rust core is headless so that mobile adapters are possible later; mobile apps are not part of desktop v1.

## Supported photos

Extensions are case-insensitive:

| Format | Extensions | What TurboCull displays |
| :--- | :--- | :--- |
| Camera RAW | `3fr`, `ari`, `arq`, `arw`, `bay`, `cap`, `cr2`, `cr3`, `crw`, `cs1`, `dcr`, `dcs`, `dng`, `drf`, `eip`, `erf`, `fff`, `gpr`, `iiq`, `k25`, `kdc`, `mdc`, `mef`, `mos`, `mrw`, `nef`, `nrw`, `orf`, `ori`, `pef`, `ptx`, `pxn`, `raf`, `raw`, `rw2`, `rwl`, `sr2`, `srf`, `srw` | An embedded JPEG, if usable. The extension alone does not guarantee a preview. |
| JPEG | `jpg`, `jpeg` | The image itself. |
| HEIF | `hif`, `heic`, `heif` | The image itself if a compatible runtime decoder is available. |

TurboCull uses an embedded thumbnail or preview sized for the current view when available. Standalone JPEG and HEIF images are decoded from the image itself, so they can be slower to load than RAW previews, depending on their dimensions and detail. RAWs without a usable preview and HEIFs without a compatible decoder can still be listed and rated. PNG, TIFF and other formats not listed above are not supported as photos.

## Status

TurboCull is in its initial alpha (`0.1.0-alpha.1`), not a stable release.

| Item | State |
| :--- | :--- |
| Desktop testing | Tested on Windows 11. Partial hands-on checks on macOS 26.7.2 covered JPEG and ARW loading, filtering, sorting, rating, Keep, and whole-folder and selected JPEG conversion. Basic operation was reported on Ubuntu 24.04; the individual workflows checked were not recorded. Other OS versions and Linux distributions have not been tested by hand. |
| Packages | Unsigned Windows x64 setup and ZIP, macOS arm64 archive, and Linux x64 archive built on GitHub's `ubuntu-latest` image. Homebrew and source builds are also available. |
| Camera coverage | Real RAW testing is limited to Sony ILCE-1. Other common RAW formats use an embedded JPEG preview and have synthetic tests only. A RAW without a usable preview cannot be shown. |
| Editor compatibility | XMP sidecars are not yet checked in Lightroom or other editors. |
| CI | The [GitHub Actions workflow](.github/workflows/release.yml) is configured to test and package Windows x64, macOS Apple Silicon, and `ubuntu-latest` x64. Ubuntu 24.04 x64 runs tests from source but does not produce a release package. This is not a full GUI pass. |

A passing headless test does not verify a photo workflow in the window. Start with disposable copies of photos.

Local builds have opened HEIF photos with the bundled libheif decoder on Windows, macOS, and Ubuntu 24.04. A local Windows package also ran on a second machine, and a local Linux archive ran in a separate Ubuntu 24.04 guest without build tools. These checks do not certify the public installer or CI-built archives, other distributions, or all HEIF encodings.

## Installation

**Prefer building from source if you want to avoid warnings about downloaded unsigned builds.** The macOS Homebrew formula compiles TurboCull on your Mac, avoiding the usual Gatekeeper warning for a quarantined unsigned download. On Linux, a [local source build](docs/contribute.md#for-developers) also avoids running a downloaded unsigned TurboCull binary; macOS Gatekeeper and Windows SmartScreen do not apply on Linux. Source builds are not signed or notarized.

- **Windows x64:** When a release is available, download the setup EXE or portable ZIP from [Releases](https://github.com/ratdon/TurboCull/releases). Compare the download's SHA-256 with its `.sha256` file. The EXE installs for the current user. For the ZIP, extract all files and launch `TurboCull.exe`. Native DLLs can require the [Microsoft Visual C++ Redistributable (x64)](https://aka.ms/vs/17/release/vc_redist.x64.exe).
- **Unsigned Windows builds:** SmartScreen may warn or block installation. Confirm the download came from this project's release page. Follow your organization's security policy. Screenshots will be added after a clean-machine test.
- **macOS Apple Silicon:** When a release is available, download the `aarch64-apple-darwin` archive and its `.sha256` from [Releases](https://github.com/ratdon/TurboCull/releases). Verify the checksum, extract the complete archive, and run `./turbocull` from the extracted folder. No signed or notarized app or DMG is provided. Alternatively, the Homebrew formula builds from `main` and installs `jpeg-turbo` and `libheif` separately:

  ```sh
  brew tap ratdon/turbocull https://github.com/ratdon/TurboCull.git
  brew trust --formula ratdon/turbocull/turbocull
  brew install --HEAD ratdon/turbocull/turbocull
  turbocull
  ```

- **Linux x64:** When a release is available, download the `x86_64-unknown-linux-gnu` archive and its `.sha256` from [Releases](https://github.com/ratdon/TurboCull/releases). Verify the checksum, extract the complete archive, and run `./turbocull`, not `turbocull-bin`. No WSL is required. The archive needs a compatible system runtime and graphics stack; older Ubuntu versions may need a source build. See the [contributor guide](docs/contribute.md#for-developers) and [usage notes](docs/contribute.md#for-users).

The release packages bundle TurboJPEG, libheif, and the libde265 HEVC decoder, so you do not need to install those separately. They also include third-party notices and licence texts. OS requirements still apply; see the [release guide](docs/release.md#runtime-dependencies-and-notices-in-ci).

## Getting started

1. Use **File > Open Folder...** to open a folder of disposable photo copies. TurboCull does not scan subfolders.
2. Open **Help > Getting Started** for a tour of browsing, rating and marking photos Keep. It shows your current keyboard shortcuts.
3. Clear any selection before rating just the displayed photo. Otherwise, a rating applies to every selected photo.

> [!WARNING]
> **Never overwrite `.turbocull.db`.** Do not delete it or its renamed copies by hand. These files can hold star ratings and **Keep** marks that are not saved anywhere else. Copying only the photos can leave those decisions behind.
>
> Prefer **Tools > Copy...** or **Tools > Move...** in TurboCull to carry decisions with the photos. If you use Finder, File Explorer, or another file manager, close TurboCull in both folders first. If both folders contain `.turbocull.db`, choose **Keep Both** or **Rename**, not **Replace**. If neither option is available, skip the overwrite and copy the incoming database under a separate, unused name such as `.turbocull (1).db`, leaving the destination's `.turbocull.db` untouched. If a database still has a `-wal` file, use TurboCull's tools instead of copying the database by hand.
>
> A complete scan of the writable destination folder can merge decisions from recognised copies for verified matching photos. Review the report before choosing **Delete renamed databases**, if offered. **Cancel** keeps the copies without undoing the merge. See the [usage notes](docs/contribute.md#for-users) for conflicts and missing photos.

See the [usage notes](docs/contribute.md#for-users) for saved data and troubleshooting.

## Common settings

| Setting | What to use it for |
| :--- | :--- |
| **Settings > Advanced > Performance > Graphics adapter** | Leave **Power saving** on by default. Choose **High performance** to prefer a higher-performance adapter, then restart TurboCull. This does not select a graphics API. |
| **Settings > Advanced > Photo viewer > Pinned zoom cache slots** | Request 5–15 full-detail slots (default 5), counting the displayed photo. TurboCull may use fewer to stay within the available memory budget. |
| **Settings > Rating and culling > Auto-advance** | Move to the next photo after rating or toggling Keep on the displayed photo. |
| **Settings > Text and icons** | Change interface text and icon sizes separately. Change thumbnail size under **Thumbnails**. |
| **Settings > Advanced > Folders and files > Open folders read-only** | Keep culling decisions on this computer when opening folders instead of writing them directly to the folder database. |

## Features

- **Browse and inspect.** Thumbnail grid, fullscreen and separate preview window, zoom and pan, focus peaking, and a luma histogram. RAW analysis uses preview pixels, not sensor data.
- **Keep your framing.** Use **Pin Zoom and Pan** in fullscreen to carry framing between photos in the same folder. Previous/next waits for the selected preview to draw, so holding a navigation key does not skip unseen photos.
- **Cull and organize.** Rate photos from 0 to 5 stars, mark them Keep, and sort, filter, or group them manually or by burst. Apply decisions to one photo or a selection.
- **Keep decisions portable.** Save decisions in a per-folder SQLite database or keep them local for read-only folders. Import or export star ratings and the Keep flag with XMP sidecars.
- **Manage and export files.** Copy, move, and rename with templates and companion-file handling. Export a folder or selection to sRGB JPEGs without modifying the originals.

See the [usage notes](docs/contribute.md#for-users) for controls and workflows, and [Status](#status) for what's been tested by hand.

## Performance

On Windows 11 with an Intel i7-11800H and an internal SSD, a headless first scan of 2,004 RAW files took **4.4-4.5 seconds** in two runs. The test used copies of six photos, a fresh database, and a warm filesystem cache. It measured scanning, not time to display or decode every preview.

That workload has not been measured on macOS, Linux, or other hardware.

JPEG, HEIF and pinned RAW previews can load ahead into a bounded memory cache. TurboCull gives the displayed photo priority and reduces prefetch under memory or CPU pressure. Cache misses and decoding speed still depend on photo size, encoding, and hardware.

## Limitations

- **No colour labels.** TurboCull has three states per photo: star rating, Keep, unflagged. It does not read, write or show colour labels (`xmp:Label`, Lightroom/Bridge labels, digiKam pick colours). It leaves those fields unchanged in sidecars.
- **A rating of `-1` (rejected by another application) is not stored.** TurboCull leaves that value unchanged.
- **No RAW decoding.** RAW fallback is planned and needs explicit user approval. Photos without a usable embedded preview are listed, not developed.
- **Name-matched photos.** A photo without capture time or camera model is matched by file name. A different photo saved later under the same name keeps the earlier decision until you review it.
- **No GPU JPEG decoder.** See [JPEG decoding backends](docs/design-doc.md#55-jpeg-decoding-backends).
- **No delete command.** TurboCull never deletes source photos.

## Safety principles

- Culling decisions do not edit the source image. An explicit Rotate saves eligible JPEGs losslessly. Names, folders and sidecars change only through explicit commands.
- A decision is committed to SQLite (the folder database, or this computer's copy for a read-only folder) before the app reports it saved.
- A rating applies only to the displayed, verified photo or to the explicit selection.
- A failed or refused sync never discards locally committed decisions. Read-only, conflicting, unrelated or live databases are refused.
- Publication of the folder database never overwrites blindly. WAL-active SQLite (write-ahead log) is backed up through the SQLite API.
- Multi-file jobs are journalled before any file changes. A move removes the source only after the destination files and decisions are durable.
- Photo identity uses a metadata/path key. That key is matching evidence, not proof of identity. A changed or ambiguous key never inherits another file's decisions silently; the user chooses **Same Photo** or **New Occupant**. A copy or move asks before it uses a name held by a photo it cannot confidently match.
- Ambiguous evidence fails closed and keeps both states.

## Documentation

| Document | Contents |
| :--- | :--- |
| [Design specification](docs/design-doc.md) | Product behaviour, safety rules, and technical contracts. |
| [Contributor guide](docs/contribute.md) | Developer setup, CI, profiling, and user workflows. |
| [Architecture](docs/architecture.md) | Short design overview with links to the full specification. |
| [Release guide](docs/release.md) | Packaging, licensing, and checks before publishing. |
| [Agent instructions](AGENTS.md) | Working rules for contributors and coding agents. |

## Contributing

Follow [AGENTS.md](AGENTS.md). Add tests for changed behaviour. Use synthetic fixtures and leave private photo data out of reports and commits.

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
