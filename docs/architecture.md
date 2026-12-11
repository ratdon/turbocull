# Architecture

<!-- TOC:BEGIN -->
<details>
<summary>Table of Contents</summary>

- [Crates and layers](#crates-and-layers)
- [Core modules](#core-modules)
- [Desktop modules](#desktop-modules)
- [Command surfaces](#command-surfaces)
- [Platform adapters](#platform-adapters)
- [Storage](#storage)
- [Identity](#identity)
- [Concurrency](#concurrency)
- [Mutation and recovery](#mutation-and-recovery)

</details>
<!-- TOC:END -->

TurboCull is a non-destructive photo culler for large folders. This page summarizes the
[design specification](design-doc.md). For test commands, see the [contributor guide](contribute.md#for-developers).

## Crates and layers

```mermaid
flowchart LR
  UI[Desktop window] --> Adapter[Desktop adapters]
  UI --> Core[Headless core]
  Adapter --> Core
  Adapter --> OS[Native file system, dialogs and GPU]
```

See [design §2: system architecture](design-doc.md#2-system-architecture--cargo-workspace-layout).

## Core modules

The headless core owns matching, decisions, cache policy and recoverable file operations. It does not depend on the desktop UI.
Portable database merges and file transfers share the group-update policy: newer collapse settings win,
the manual-edit flag is retained, and equal-time disagreements in collapse settings are reported as conflicts.
Ungroup Bursts checks the affected photos against live file versions and rechecks automatic membership inside the database transaction before committing.
See [design §2: layer ownership](design-doc.md#2-system-architecture--cargo-workspace-layout).

## Desktop modules

The desktop shell reads embedded JPEG previews where available. It gives the displayed image priority over nearby previews and thumbnails.
Ordinary RAW viewing uses embedded previews with on-demand inspection. Standalone JPEG, HEIF, and pinned RAW share a full-detail path: bounded RAM holds neighbour pixels, and the viewer prepares and uploads the displayed image or viewport region. Grid and viewer requests can share a version-checked standalone JPEG read.
Full-detail prefetch adjusts admissions and worker concurrency to live memory and CPU headroom. Unknown memory disables speculative work without blocking the displayed photo.
On Linux, decode budgeting considers the host memory estimate and visible cgroup limits. A failed
memory probe is reported without adding a fixed photo-size limit; cache and format safeguards remain.
See [design §5: preview and memory architecture](design-doc.md#5-memory-management--dual-sliding-window-architecture).

## Command surfaces

The grid and viewer let users review, filter and select photos before running an action. A rating must target the correct photo. Selection-only JPEG conversion snapshots the grid selection so that later selection changes or a collision prompt cannot change the inputs.
See [design §13: views and controls](design-doc.md#13-views-filtering--configuration).

## Platform adapters

Adapters provide native file access, folder locks, dialogs and display. Core policy does not assume every file system offers the same operations.
On Unix the desktop browser resolves folder aliases both while scanning and after a folder is open.
Linux windows share the `turbocull` desktop ID; Wayland uses client-side title decorations where needed.
See [design §4: folder isolation](design-doc.md#4-multi-instance-isolation--file-locking-strategy)
and [§12: file system and job contracts](design-doc.md#12-portable-filesystem--job-contracts).

## Storage

Ratings and Keep are database decisions, not edits to original image bytes. The working database is in the folder or on this computer, depending on storage mode.
After a complete direct-mode scan with photos, the [scan worker](../crates/turbocull_egui/src/spawn.rs) calls the [desktop adapter](../crates/turbocull_egui/src/platform/scan_copies.rs) to verify and consolidate renamed folder databases. The [desktop dialog](../crates/turbocull_egui/src/app/scan_copies.rs) reports the outcome and asks before cleanup; the core owns [merge](../crates/turbocull_core/src/db/portable/merge.rs) and [missing-row](../crates/turbocull_core/src/db/missing.rs) policy.
See [design §9: database schema](design-doc.md#9-sqlite-database-schema-turboculldb)
and [§14: storage modes and scan recovery](design-doc.md#14-local-sessions-synchronization--recovery).

## Identity

Metadata and the relative path provide matching evidence. Ambiguous evidence must not silently attach an old decision to a different photo.
See [design §8: photo matching](design-doc.md#8-metadata-based-photo-matching).

## Concurrency

The window prioritizes navigation and the displayed image. Scans, preview warming and file jobs run in the background under bounded policies.
Previous/next waits for the selected photo to draw. Taps during loading are not queued, and a decode error stops held-key skimming.

The desktop frame dispatches work to these runtime paths:

```mermaid
flowchart LR
    UI["Desktop frame"] --> Session["Folder open and close"]
    UI --> DB["Database page and edit worker"]
    UI --> Jobs["Scan, sync and file jobs"]
    UI --> Convert["JPEG conversion"]
    UI --> Preview["Foreground, neighbour and thumbnail lanes"]
    UI --> Analysis["Histogram lane"]
    UI --> Browser["Folder-tree listing"]
```

See [design §2.1: responsiveness and background work](design-doc.md#21-culling-responsiveness--background-work).

## Mutation and recovery

File jobs record a recovery plan before mutation. A move must not remove its source before the destination is durable.
See [design §10: recoverable file operations](design-doc.md#10-recoverable-copy-move--rename),
[§11: optional XMP](design-doc.md#11-optional-ratings-only-xmp),
[§16: JPEG export](design-doc.md#16-background-resized-jpeg-export),
and [§14: session recovery](design-doc.md#14-local-sessions-synchronization--recovery).
