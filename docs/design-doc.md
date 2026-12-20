# Production Design Specification: TurboCull

<!-- TOC:BEGIN -->
<details>
<summary>Table of Contents</summary>

- [Scope, goals and non-goals](#scope-goals-and-non-goals)
- [1. Executive Summary & Core Principles](#1-executive-summary--core-principles)
  - [1.1 Core Engineering Principles](#11-core-engineering-principles)
  - [1.2 Preview Quality Contract](#12-preview-quality-contract)
  - [Terms](#terms)
- [Functional requirements](#functional-requirements)
- [Non-functional requirements](#non-functional-requirements)
- [Area index](#area-index)
- [2. System Architecture & Cargo Workspace Layout](#2-system-architecture--cargo-workspace-layout)
  - [2.1 Culling Responsiveness & Background Work](#21-culling-responsiveness--background-work)
- [3. Technology Stack & Decision Matrix](#3-technology-stack--decision-matrix)
  - [3.1 Adopted Component Matrix](#31-adopted-component-matrix)
  - [3.2 Rejected Alternatives & Trade-off Analysis](#32-rejected-alternatives--trade-off-analysis)
- [4. Multi-Instance Isolation & File Locking Strategy](#4-multi-instance-isolation--file-locking-strategy)
- [5. Memory Management & Dual Sliding Window Architecture](#5-memory-management--dual-sliding-window-architecture)
  - [5.1 Fullscreen Sliding Window](#51-fullscreen-sliding-window)
  - [5.2 Browser Grid Mode: Virtualized Thumbnail Matrix](#52-browser-grid-mode-virtualized-thumbnail-matrix)
  - [5.3 Dynamic Resolution & Zoom-to-Decode Pipeline](#53-dynamic-resolution--zoom-to-decode-pipeline)
  - [5.4 Analysis Debouncing](#54-analysis-debouncing)
  - [5.5 JPEG Decoding Backends](#55-jpeg-decoding-backends)
  - [5.6 Failure Log](#56-failure-log)
  - [5.7 HEIF/HEIC/HIF Photos](#57-heifheichif-photos)
  - [5.8 Any RAW Format and Lenient Loading](#58-any-raw-format-and-lenient-loading)
- [6. Focus Peaking & Histogram](#6-focus-peaking--histogram)
  - [6.1 Analysis Pipeline](#61-analysis-pipeline)
  - [6.2 Controls](#62-controls)
- [7. Configurable Burst Stacking](#7-configurable-burst-stacking)
  - [7.1 Time-Gap Thresholding Algorithm](#71-time-gap-thresholding-algorithm)
  - [7.2 Stack Group UI & Interactions](#72-stack-group-ui--interactions)
- [8. Metadata-Based Photo Matching](#8-metadata-based-photo-matching)
  - [8.1 Candidate Matching Key](#81-candidate-matching-key)
  - [8.2 Location Changes & Ambiguity](#82-location-changes--ambiguity)
- [9. SQLite Database Schema (`.turbocull.db`)](#9-sqlite-database-schema-turboculldb)
  - [9.1 Portable Decision State](#91-portable-decision-state)
  - [9.2 Edit Timestamps & Merge Policy](#92-edit-timestamps--merge-policy)
  - [9.3 Local Control Records & Durability](#93-local-control-records--durability)
- [10. Recoverable Copy, Move & Rename](#10-recoverable-copy-move--rename)
  - [10.1 Core Policy & Platform Execution](#101-core-policy--platform-execution)
  - [10.2 Transfer Plan & Recovery](#102-transfer-plan--recovery)
  - [10.3 Controls & Collision Policy](#103-controls--collision-policy)
  - [10.4 Shared EXIF-Based Naming & Destination Routing](#104-shared-exif-based-naming--destination-routing)
  - [10.5 Plain File Operations](#105-plain-file-operations)
- [11. Optional XMP Interchange](#11-optional-xmp-interchange)
  - [11.1 Export Ratings and Keep Flags](#111-export-ratings-and-keep-flags)
  - [11.2 Import Decisions & Rebuild Database](#112-import-decisions--rebuild-database)
  - [11.3 Ownership-Aware Purge XMP](#113-ownership-aware-purge-xmp)
- [12. Portable Filesystem & Job Contracts](#12-portable-filesystem--job-contracts)
- [13. Views, Filtering & Configuration](#13-views-filtering--configuration)
  - [13.1 Browser, Preview Pane & Fullscreen](#131-browser-preview-pane--fullscreen)
  - [13.2 Filtering, Sorting & Navigation](#132-filtering-sorting--navigation)
  - [13.3 Default Configurable Keybindings](#133-default-configurable-keybindings)
  - [13.4 Central Settings & Defaults](#134-central-settings--defaults)
  - [13.5 Rotate](#135-rotate)
  - [13.6 Touchscreen Mode](#136-touchscreen-mode)
- [14. Local Sessions, Synchronization & Recovery](#14-local-sessions-synchronization--recovery)
  - [14.0 Storage Modes](#140-storage-modes)
  - [14.1 Opening a Folder (local-copy mode)](#141-opening-a-folder-local-copy-mode)
  - [14.2 Database Synchronization (local-copy mode)](#142-database-synchronization-local-copy-mode)
  - [14.3 Successful Cleanup & Failed-Sync Recovery](#143-successful-cleanup--failed-sync-recovery)
  - [14.4 Size-Threshold Cleanup Prompt](#144-size-threshold-cleanup-prompt)
  - [14.5 Session-Approved RAW Rendering & File Errors](#145-session-approved-raw-rendering--file-errors)
- [15. Future Scope & Roadmap](#15-future-scope--roadmap)
  - [Mandatory First Fix: Remount Recovery](#mandatory-first-fix-remount-recovery)
  - [Optional Post-v1 Roadmap](#optional-post-v1-roadmap)
  - [15.1 Culling Edit History & Undo/Redo](#151-culling-edit-history--undoredo)
  - [15.2 Slideshow (Future Scope)](#152-slideshow-future-scope)
  - [15.3 Action After Batch Jobs (Future Scope)](#153-action-after-batch-jobs-future-scope)
- [16. Background Resized-JPEG Export](#16-background-resized-jpeg-export)
  - [16.1 Scope & Rendering](#161-scope--rendering)
  - [16.2 Dimensions & Orientation](#162-dimensions--orientation)
  - [16.3 Naming, Destination & Job Control](#163-naming-destination--job-control)
  - [16.4 Conversion Performance](#164-conversion-performance)
- [17. Profiling & Verification](#17-profiling--verification)
  - [17.1 Performance Measurements](#171-performance-measurements)
  - [17.2 Required Behaviour & Recovery Checks](#172-required-behaviour--recovery-checks)
- [Design constraints and defaults](#design-constraints-and-defaults)
  - [Defaults](#defaults)
- [Risks](#risks)

</details>
<!-- TOC:END -->

This specification describes TurboCull's intended behaviour, safety rules, and technical contracts. It does not report which workflows or platforms have been verified.

## Scope, goals and non-goals

- **Scope:** desktop v1 culling of one selected directory at a time: view, rate and tag, publish/reopen the portable database, filter/sort/select, copy/move/rename, export JPEGs from previews.
- **Goals:** fast embedded-preview culling (PRN-01, PRN-02), durable decisions (PRN-07), non-destructive operations (PRN-10), evidence-based performance (PRN-13).
- **Non-goals (desktop v1 exclusions):** culling edit history and undo/redo (Section 15.1), mobile UIs (FUT-13), synchronized comparison (FUT-14), source-photo deletion (UI-51), slideshow (Section 15.2), post-batch sleep/shutdown actions (Section 15.3), in-app video (TEC-18), general photo editing, automatic reject decisions (FUT-25), touch gestures beyond Section 13.6 (FUT-12).

## 1. Executive Summary & Core Principles

TurboCull is an open-source, lightweight photo culling application for high-volume collections (2 MP to 100+ MP). It serves the author's workflow first, before broader public release.

- **PRN-01** **Speed target:** Navigation at **12 photos/s** is an engineering headroom target for testing. It is not a measured claim and not the expected user pace. The user skim pace is a configurable interval (Section 13.2), initially 200 ms (5 photos/s). The headroom keeps that pace smooth on slower storage, larger previews and busier machines.
- **PRN-02** **Priorities:** Embedded previews, durable ratings and tags, and keyboard-driven review come before RAW development.
- **PRN-03** **Validation scope:** Initial real-camera validation covers Sony ARW. Other RAW formats use synthetic tests until real samples exist. Do not claim other-camera behaviour or editor compatibility from ARW results.
- **PRN-04** **Fixtures:** Keep private camera images out of the public tree, history, and release artifacts.
- **PRN-05** **Test order:** Prioritize large-folder profiling. Keep synthetic error/ambiguity tests at their dependent phase gates. Broader real-world edge fixtures may follow.

### 1.1 Core Engineering Principles

- **PRN-06** **Embedded-preview fast path:** Extract embedded JPEGs with supported container parsers and decode at a suitable scale. Never develop sensor RAW data automatically. A warning and explicit session-wide approval enable the slower viewing fallback when no usable preview exists. Desktop v1 preview-to-JPEG conversion uses only source or embedded JPEG pixels; a previewless RAW-render conversion fallback is future scope.
- **PRN-07** **Durable decision state:** a writable folder keeps its decisions directly in the folder's `.turbocull.db` (**direct mode**, the default). A read-only folder keeps them in an OS-local SQLite database and publishes `.turbocull.db` by synchronization (**local-copy mode**). Section 14.0 selects the mode. Both databases hold decisions and minimal supporting metadata, never thumbnail blobs. They are not disposable caches.
- **PRN-08** **Single writer per folder:** Independent instances may cull different folders. An exclusive folder-session lock stops a second instance from opening the same folder for culling, including through path aliases.
- **PRN-09** **Database-first interchange:** XMP optionally exchanges star ratings and Keep flags. Export, import, rebuild from XMP, and ownership-checked Purge XMP are explicit actions, separate from automatic database synchronization.
- **PRN-10** **Non-destructive culling:** No photo-delete command. No metadata or generated identifier is written into source image contents. Explicit renames/moves, move-source removal after success, owned-sidecar purging and confirmed database cleanup each have their own safeguards.
- **PRN-11** **Configurable behaviour:** User-facing thresholds, cache sizes, resolution policies, controls and navigation preferences are validated settings with documented defaults, not scattered magic values. Safety invariants (for example, preserving ambiguous matches) are not options.
- **PRN-12** **Portable core:** Business logic does not depend on UI, GPU, absolute paths or mandatory volume IDs. Design capability-aware filesystem and job contracts now. Native mobile frontends come later; zero refactoring is not promised.
- **PRN-13** **Evidence-based performance:** Profile before tuning defaults or publishing latency, throughput, memory or battery claims. Culling work takes precedence over optional analysis and background JPEG export.

### 1.2 Preview Quality Contract

- **PRN-14** Focus peaking and the histogram describe the displayed preview, not RAW sensor data. They support decisions; they never make keep/reject decisions.
- **PRN-15** Embedded-preview dimensions can be lower than sensor resolution. Show the actual dimensions. 100% inspection refers to preview pixels.
- **PRN-16** Use a factual notice, not a blanket liability disclaimer. Difficult low-light/high-ISO decisions may go to a RAW editor.
- **PRN-17** Background JPEG export makes resized source images for a keepsake video. It is not final RAW development. Keep the camera-rendered look; no automatic brightness correction. Later RAW processing is a separate workflow.

### Terms

| Term | Meaning |
| :--- | :--- |
| **Keep flag / tag** | A per-photo on/off keep marker, independent of the 0-5 star rating. Not a keyword or face tag. |
| **Folder session** | One instance's exclusive ownership of one folder while it is open for culling. |
| **Direct mode** | Default for a writable folder. Edits commit directly to `.turbocull.db` beside the photos. No OS-local decision copy and no synchronization (Section 14.0). |
| **Local-copy mode** | For a folder set read-only in Settings, or found unwritable at open. Edits commit to the OS-local database; synchronization publishes `.turbocull.db` (Sections 14.1-14.4). |
| **OS-local database** | Local-copy mode only: the working SQLite database in OS app-data storage. All edits commit here first. |
| **Portable database** | `.turbocull.db` beside the photos. Direct mode: the working database. Local-copy mode: a published snapshot of the OS-local database. |
| **Local control store** | Small OS-local SQLite store for this computer's operation journals in direct mode. It holds no decisions and is never synchronized. |
| **Plain file job** | A whole-folder copy, move, rename or conversion started from **File operations** without culling the folder (Section 10.5). |
| **Plain-job journal** | One app-wide OS-local store for the journals of plain file jobs (ARC-35). It holds no decisions and is never synchronized. |
| **`metadata_hash`** | A hash of a small metadata tuple (Section 8.1). Matching evidence, not proof of identity. |
| **Embedded preview** | A JPEG stored inside a RAW file by the camera. A RAW can hold several sizes. |
| **Skim / inspection image** | Skim: the viewer-sized decode used while navigating. Inspection: a higher-detail decode of the current photo only. |
| **View (grid)** | The number of tiles that fit the grid at its largest layout on the current monitor (Section 5.2). |
| **Companion bundle** | A RAW primary, its same-stem JPEG and its sidecars, handled as one unit. |
| **Generation** | A counter of local portable-state changes; it records which changes a snapshot holds. |
| **Foreground lane** | Navigation, presenting the current photo, and committing its rating/tag (Section 2.1). |

## Functional requirements

Numeric targets only where the design states them. Source rules in the last column.

| ID | Requirement | Numeric target | Rules |
| :--- | :--- | :--- | :--- |
| **FR-01** | Rate and tag the displayed or selected photos; report saved only after the local commit | 0-5 stars; Keep on/off | STK-06, STK-08, DB-19, SYN-05 |
| **FR-02** | Sliding preview window around the current photo | 10 previous / current / 10 next (up to 21 slots) | PRV-02, SET-16 |
| **FR-03** | Virtualized grid thumbnails | 120 x 120 tile; cache 5,000; 1 GB ceiling; 3 overscan rows; current + 1 next + 1 previous view | PRV-10, PRV-26, PRV-30, PRV-32, PRV-38 |
| **FR-04** | Paced skimming | start delay 400 ms; interval 200 ms (minimum 50 ms); faster/slower step 20 %, at least 25 ms | UI-74, UI-79 |
| **FR-05** | Step zoom and pan | step 25 % (keys 1/2, wheel 1/4 per notch); maximum 8 physical px per preview px; pan step 10 % | PRV-48, PRV-49, PRV-52, PRV-54 |
| **FR-06** | Inspection upgrade and pinned full-detail viewing | dwell 1 s by default, accepts 0 ms; Pin is off by default | PRV-41, PRV-44, PRV-45 |
| **FR-07** | Large-preview prompt | fit more than 25 % above the medium preview | PRV-71 |
| **FR-08** | Failure log | 500 entries; 512 KiB `problems.log` | PRV-81 |
| **FR-09** | Decode bounds (JPEG, HEIF, RAW preview) *(1.8.7)* | edge ≤ 65,535 px; known free memory: over-share decode runs alone; unknown: no fixed photo-size bound; HEIF `Exif` item ≤ 512 KiB | PRV-87, PRV-91, PRV-122..PRV-126 |
| **FR-10** | RAW preview discovery | 512 KiB head; ≤ 32 IFDs; scan ≤ 32 MiB; ≤ 16 streams | PRV-108, PRV-109 |
| **FR-11** | Folder tree listing *(1.7.3)* | every subfolder; no app cap (file system only) | UI-11 |
| **FR-12** | Recent paths and names | 15 paths; 20 plain names + 20 templates per kind | UI-17, UI-18 |
| **FR-13** | Idle sync (local-copy mode) | 5 min inactivity | SYN-52, SET-35 |
| **FR-14** | Unsynced-session cleanup prompt | 500 MB | SYN-65, SET-39 |
| **FR-15** | Idle close of `.turbocull.db` (direct mode) | 3 min | SYN-22 |
| **FR-16** | Destination-unavailable retry | 5 s | XFR-24 |
| **FR-17** | JPEG export size | longest edge 2048 px; never upscale | EXP-20, EXP-23 |
| **FR-18** | Hide pointer in fullscreen | 3 s (0-60 s) | SET-28 |
| **FR-19** | Text and icon size | 100 % (75-200 %) | SET-43 |
| **FR-20** | Touchscreen controls | star ≤ 44 px at 100 %; size 50-300 %; tap zone 15 % (5-40 %); arrow transparency 70 % | TCH-07, TCH-09, TCH-11 |
| **FR-21** | Convert offer after folder open | RAW look bounded to 20,000 root entries | SYN-48 |
| **FR-22** | Photo and folder counts per view, selection and job *(1.7.3)* | no app cap on photos in the grid index, a selection, a bulk decision, identity recovery, copy/move/rename or export, or on destination folders per job; free memory only. Memory caps stay on caches (FR-03) and decodes (FR-09) | XFR-01, XMP-05 |
| **FR-23** | XMP sidecar read *(1.7.3)* | whole file; free memory only (a refused allocation is reported, never an abort) | XMP-04 |

## Non-functional requirements

| ID | Requirement | Numeric target | Rules |
| :--- | :--- | :--- | :--- |
| **NFR-01** | Navigation headroom | 12 photos/s (test target; not a measured claim) | PRN-01, VER-05 |
| **NFR-02** | Rapid-navigation threshold | above 15 photos/s | PRV-61, SET-22 |
| **NFR-03** | Foreground core reservation | 2 logical cores (provisional) | ARC-10 |
| **NFR-04** | Per-device read throttle | 512 KiB background turns; one wait ≤ 2 s | ARC-26 |
| **NFR-05** | Foreground p95 tolerance with background work | Set from foreground latency measurements | ARC-34 |
| **NFR-06** | Viewer source framing | aspect within 1 % | PRV-20 |
| **NFR-07** | Candidate head read | 16 KiB; up to 128 KiB | PRV-19 |
| **NFR-08** | Window waits on the database worker | page load 50 ms; state read, commit, reopen 2 s; folder close 250 ms; scan batches about 0.5 s | SYN-24..SYN-29, MAT-13 |
| **NFR-09** | Local durability | `synchronous=FULL` by default | DB-20, DEF-09 |
| **NFR-10** | Buffered copy | 64 MB default buffer; bounded aggregate | XFR-04, SET-33 |
| **NFR-11** | Job speed display | shown after 0.5 s active time | XFR-18 |
| **NFR-12** | Scaled-preview latency | 40-50 ms (unverified hypothesis) | PRV-09, VER-01 |
| **NFR-13** | Power and battery | TBD(owner); no claim before measurement | PRN-13, VER-10 |

## Area index

Find design rules by their ID prefix.

| Tag | Area | Reference | Sections | IDs |
| :--- | :--- | :--- | :--- | :--- |
| `ANA` | Focus peaking, histogram | [Jump to section](#6-focus-peaking--histogram) | 6 | ANA-01..ANA-10 |
| `ARC` | Architecture, scheduling | [Jump to section](#2-system-architecture--cargo-workspace-layout) | 2, 2.1 | ARC-01..ARC-35 |
| `DB` | SQLite schema, merge, durability | [Jump to section](#9-sqlite-database-schema-turboculldb) | 9 | DB-01..DB-23 |
| `EXP` | JPEG export | [Jump to section](#16-background-resized-jpeg-export) | 16 | EXP-01..EXP-54 |
| `FR`, `NFR` | Requirements | this file | - | FR-01..FR-21, NFR-01..NFR-13 |
| `FSJ` | Provider and job contracts | [Jump to section](#12-portable-filesystem--job-contracts) | 12 | FSJ-01..FSJ-10 |
| `FUT` | Future scope | this file | 15 | FUT-01..FUT-49 |
| `KEY` | Key bindings | [Jump to section](#133-default-configurable-keybindings) | 13.3 | KEY-01..KEY-30 |
| `LCK` | Folder ownership | [Jump to section](#4-multi-instance-isolation--file-locking-strategy) | 4 | LCK-01..LCK-09 |
| `MAT` | Photo matching | [Jump to section](#8-metadata-based-photo-matching) | 8 | MAT-01..MAT-28 |
| `NAM` | Naming and routing | [Jump to section](#104-shared-exif-based-naming--destination-routing) | 10.4 | NAM-01..NAM-39 |
| `PLF` | Plain file operations | [Jump to section](#105-plain-file-operations) | 10.5 | PLF-01..PLF-18 |
| `PLN`, `DEF` | Constraints and defaults | [Jump to section](#design-constraints-and-defaults) | - | PLN-03, PLN-04, PLN-10, PLN-12, DEF-01..DEF-14 |
| `PRN` | Principles | this file | 1 | PRN-01..PRN-17 |
| `PRV` | Preview memory, decode, formats, failure log | [Jump to section](#5-memory-management--dual-sliding-window-architecture) | 5 | PRV-01..PRV-127 |
| `ROT` | Rotate | [Jump to section](#135-rotate) | 13.5 | ROT-01..ROT-10 |
| `RSK` | Risks | this file | - | RSK-01..RSK-19 |
| `SET` | Settings | [Jump to section](#134-central-settings--defaults) | 13.4 | SET-01..SET-52 |
| `STK` | Burst stacking | [Jump to section](#7-configurable-burst-stacking) | 7 | STK-01..STK-14 |
| `SYN` | Storage modes, sessions, sync, recovery | [Jump to section](#14-local-sessions-synchronization--recovery) | 14 | SYN-01..SYN-76 |
| `TCH` | Touchscreen mode | [Jump to section](#136-touchscreen-mode) | 13.6 | TCH-01..TCH-23 |
| `TEC` | Technology | [Jump to section](#3-technology-stack--decision-matrix) | 3 | TEC-01..TEC-21 |
| `UI` | Views, filter, sort, navigation | [Jump to section](#13-views-filtering--configuration) | 13.1, 13.2 | UI-01..UI-80 |
| `VER` | Profiling and verification | [Jump to section](#17-profiling--verification) | 17 | VER-01..VER-24 |
| `XFR` | Copy, move, rename jobs | [Jump to section](#10-recoverable-copy-move--rename) | 10.1-10.3 | XFR-01..XFR-69 |
| `XMP` | Star ratings and Keep flags | [Jump to section](#11-optional-xmp-interchange) | 11 | XMP-01..XMP-40 |

## 2. System Architecture & Cargo Workspace Layout

The application is a Rust Cargo workspace with two crates.

- **ARC-01** **`turbocull_core`** (headless): metadata and photo matching, database transactions and merges, selection/filter state, cache policy, stacking, rename plans, transfer journals, JPEG export, XMP operations, settings, and cancellable job scheduling. It MUST NOT depend on `egui`, `wgpu`, native UI types or a specific filesystem provider. Decoder adapters may use maintained native libraries; a pure-Rust dependency graph is not promised.
- **ARC-02** **`turbocull_egui`** (desktop): window/input handling, GPU textures and analysis shaders, display colour management, and native filesystem/copy adapters that implement the core contracts. Native operations stay outside domain logic.
- **ARC-03** **Concurrency:** Bound worker counts, queues, decode allocations and export work. Priority: visible image and durable user edits, then nearby previews and visible thumbnails. Optional analysis and bulk export yield. Run blocking decoders and native operations off the UI and async executor threads.
- **ARC-04** **Results:** Tag image/analysis work with file identity, requested size and a navigation generation. Discard stale results. Coalesce progress notifications; never coalesce user edits. Cancelling a non-interruptible decoder means discarding its result; its allocation may still exist.
- **ARC-05** **Future bindings:** Keep data types and job lifetimes suitable for UniFFI. Native mobile adapters supply the same capabilities. Swift/Kotlin bindings and mobile UI are future scope.
- **ARC-06** **Build variants:** Test-only and measurement-only code compiles only through Cargo features: `fault-injection` (crash-simulation points for recovery tests) and `profiling` (latency helpers and the Section 17.1 harnesses). A release build enables neither, so it has no crash point and no harness. Unit tests stay under `#[cfg(test)]`.

### 2.1 Culling Responsiveness & Background Work

- **ARC-07** Culling is the protected **foreground lane**: navigation, presenting the current photo, and committing a rating or tag for it. Background work MUST never make it wait or measurably slow it. Background work is: the nearby-preview window (up to 21 slots), adjacent thumbnail views (Section 5.2), analysis, preview-to-JPEG conversion, copy/move/rename, XMP jobs and database sync.

**Pools and core budget**

- **ARC-08** Reserve the foreground lane for the UI thread and the visible-photo decode.
- **ARC-09** Each background class has its own bounded pool and queue. Priority order: nearby previews and the visible thumbnail view; adjacent thumbnail views; analysis; optional whole-folder thumbnail loading; conversion and transfers.
- **ARC-10** Background cores = logical cores minus a configurable foreground reservation (two logical cores where the machine has them; keep two until profiling justifies another value). On small machines a background pool shrinks to one worker and yields more often.
- **ARC-11** Hand out the remaining cores **once**, in the priority order above. Every class reads its worker count from that one budget, so two pools never claim the same cores. A class that gets no share still runs one worker. Conversion is the exception (ARC-14). The budget uses the available CPU count at startup. If that probe fails, Settings labels the fallback as an estimate.
- **ARC-12** Whole-folder thumbnail warming shares the grid pool (views first, then warming); it does not get its own pool. It takes requests only when the current and adjacent views have none queued. Rejected: a separate warming pool, because it adds a second set of tile decoders on the same device.
- **ARC-13** The nearby-preview window keeps its own thread because it owns the foreground request. A shared thread would decode neighbours between a key press and the photo the user waits for.
- **ARC-14** *(1.7.5)* Conversion workers MUST default to logical cores minus the foreground reservation (at least one). They take no share of the ARC-11 ranking, because they run at lower OS priority (ARC-19, ARC-20) and pause for the navigation gate (ARC-22). The decode-memory gate still bounds their buffers. The Settings > Performance value is an explicit override, 1-64.

**Analysis lane**

- **ARC-15** The luma histogram runs on its own analysis lane from the same decoded buffer (shared, never copied). A decode is presented as soon as it is ready; analysis fills in later. Focus peaking stays a GPU dispatch, prepared once navigation settles.
- **ARC-16** Analysis runs **only while its overlay is shown**. No histogram is computed for photos the user only passes.
- **ARC-17** The displayed photo keeps its decoded pixels (one viewer-sized buffer, released on navigation). Turning the overlay on analyses it at once, without a second decode. A finished histogram is served from a bounded per-session history.
- **ARC-18** If the lane refused an image (queue full, or a later photo displaced it), ask again after the lane drains, a bounded number of times. After that, present the photo without a histogram; never queue it ahead of navigation.

**OS scheduling, not pinning**

- **ARC-19** Background threads run at lower OS priority/QoS (macOS utility/background QoS; Windows below-normal or background mode; Linux higher nice value or idle scheduling where permitted).
- **ARC-20** Each background thread lowers **both** CPU and I/O priority at start: macOS utility QoS already lowers I/O; Linux uses `nice +10` and `ioprio_set` at the lowest best-effort class/priority; Windows requests `NtSetInformationThread(ThreadIoPriority, IOPRIO_VERY_LOW)` (WDK-declared; no documented per-thread I/O priority exists). Every background thread (neighbour lane, thumbnail pool, analysis lane, conversion workers, file jobs, sync) uses the same call. A refused request leaves the default priority. Failure is never fatal.
- **ARC-21** The OS chooses physical cores; macOS has no hard affinity. "Different cores from culling" comes from reserved headroom and priority, not pinning. Add Windows/Linux affinity hints only if measurements show a benefit.

**Preemption, yielding and the read throttle**

- **ARC-22** Visible requests pre-empt queued background work in the preview lanes. The preview lanes pause during rapid navigation (Section 5.4 signal). File jobs (copy, move, rename, XMP) run in parallel with the preview lanes and do not pause between files for preview work; they rely on lowered OS CPU/I/O priority and the read throttle below. JPEG conversion is CPU-heavy: before each photo it pauses while the viewer decodes the displayed photo, its review or inspection image or a neighbour, and during rapid navigation, at most 2 s per wait. Grid thumbnails and whole-folder warming do not pause it. Memory, decode-buffer, GPU-upload and I/O budgets include background reservations.
- **ARC-23** **Per-device read throttle:** each folder session holds one throttle, shared by every read stream opened under its lock.
    - **ARC-24** Foreground class: the visible photo, its changed-key review candidate, its inspection image.
    - **ARC-25** Background class: scan, neighbours, grid tiles, whole-folder warming, conversion, transfer.
    - **ARC-26** A foreground read **in flight** holds the device. A background read waits for it, then takes a bounded turn of **512 KiB** before it checks again. One wait never exceeds **2 s**, so a busy device slows background work but never stops it.
    - **ARC-27** A queued but unstarted visible request does not hold the device; the lanes already yield to it.
    - **ARC-28** Background jobs (conversion, transfer, sidecar, sync) read through the same throttle: a chunk waits only while the displayed photo is being read from the same device.
    - **ARC-29** Not throttled against the open folder: reads on a destination folder on another device, a conversion from a separately chosen source folder, and the portable database's own I/O.
- **ARC-30** **Throttle counters:** per device, count foreground reads, background waits (count, total, longest, hits on the 2 s bound) and background bytes. A measurement window can be read on its own. The navigation harness runs four background readers through the same provider and throttle during the navigation script. Cold or removable storage is **not** covered.

**No session hand-off**

- **ARC-31** A background file job never takes the folder session from the viewer. It uses its own SQLite connection under the same folder ownership (WAL readers beside the serialized writer, short write transactions) and its own provider handles.
- **ARC-32** Only photos that a job is actively moving or renaming are busy. Edits to them are refused with a clear message until the job commits. All other photos stay viewable and editable.
- **ARC-33** A copy reads its decision subset at the destination-merge stage, so edits made during the file copy are carried.

**Plain-job journal** *(1.8.0)*

- **ARC-35** One app-wide OS-local SQLite store in the application-data directory holds the journals of plain file jobs (PLF-15). It is separate from each folder's local control store. It records absolute source and destination locations (local only, never synchronized or published), the bundle plan, conflict answers and completion stages. It holds no decisions. It is read at every start (PLF-16).

**Acceptance**

- **ARC-34** Measure median/p95/p99 navigation, first-image and edit-commit latency with each background class idle and active, including conversion, transfer and adjacent thumbnail-view loading together. A background job MUST NOT raise foreground p95 beyond a tolerance set by comparing foreground latency with background work idle and active. Exceeding it is a scheduling defect, not an accepted cost.

## 3. Technology Stack & Decision Matrix

### 3.1 Adopted Component Matrix

| ID | Subsystem | Selected Tech | Rationale |
| :--- | :--- | :--- | :--- |
| **TEC-01** | **Language** | Rust (`edition = "2024"`) | Memory safety; explicit resource ownership. |
| **TEC-02** | **GUI** | `egui` + `eframe` | Desktop grid, fullscreen viewer, detachable preview windows. |
| **TEC-03** | **Graphics** | `wgpu` | GPU rendering and WGSL focus peaking on supported backends. |
| **TEC-04** | **Preview extraction** | Container-aware byte-offset extraction (`rawtojpg` pattern) | Read embedded JPEGs without sensor development. TIFF-based and ISO Base Media formats (for example CR3) need suitable parsers. Preview size and presence are not guaranteed. |
| **TEC-05** | **JPEG decoding** | `turbojpeg-rs` / libjpeg-turbo | SIMD decoding with DCT fractional scales, then resize to the requested size where needed. |
| **TEC-06** | **EXIF parsing** | `nom-exif` / `kamadak-exif` candidates | Required metadata without an ExifTool subprocess. Validate coverage on supported-camera samples before choosing versions. |
| **TEC-07** | **HEIF/HEIC/HIF decoding** | libheif + libde265 (LGPL-3.0), loaded at run time; never x265 | Section 5.7. Optional: without the library, HEIF photos stay listed and rateable. |
| **TEC-08** | **Optional RAW rendering** | Maintained LibRaw adapter (for example `rsraw`) | Only after session-wide approval when no usable preview exists. Camera support and packaging need maintenance. |
| **TEC-09** | **Database** | `rusqlite`, local SQLite WAL, backup API | Durable decisions, serialized writes, consistent snapshots, explicit row-level merge. WAL does not reconcile separate databases. |
| **TEC-10** | **Concurrency** | `rayon` + `tokio` + `crossbeam-channel` | Bounded workers and channels; zero overhead is not assumed. |
| **TEC-11** | **Filesystem operations** | Platform-native operations with buffered fallback | Native same-filesystem rename and optimized copy where capabilities permit; job control stays in core. |
| **TEC-12** | **Native file pickers** | `rfd` (Windows `IFileDialog`, macOS `NSOpenPanel`, XDG portal) | Folder selection for path fields and File > Open Folder (Section 13.1). |

- **TEC-13** Pin and verify dependency versions, native build requirements, licences, supported camera formats and target GPU capabilities. Performance and power claims need measurements, not library reputation.

### 3.2 Rejected Alternatives & Trade-off Analysis

- **TEC-14** **ExifTool in the primary pipeline:** Rejected. Native metadata/preview extraction replaces it. No ExifTool updater in v1.
- **TEC-15** **Unconditional RAW development:** Rejected for normal culling and for desktop v1 preview-to-JPEG conversion. An explicitly approved viewing fallback remains, without preview-path speed. A separately approved previewless conversion fallback is future scope.
- **TEC-16** **OpenCV and automatic face/blink/blur decisions:** Not in v1. Lightweight peaking is the visual aid. EXIF AF-point rectangles/circles are not committed v1 features.
- **TEC-17** **Native OS copy/progress dialogs:** Rejected. TurboCull runs and reports transfers itself. Native filesystem/copy APIs are still preferred where suitable. Native *folder picker* dialogs are used (Section 13.1); that is a different thing.
- **TEC-18** **In-app video/GIF generation:** Out of scope. JPEG export supplies frames for an external keepsake-video workflow.
- **TEC-19** **Full-file checksums for photo discovery:** Rejected for scan/matching. Read minimal metadata and preserve ambiguity. Digests of small TurboCull-created sidecars are a separate, accepted ownership safeguard.
- **TEC-20** **Hardware JPEG decoder:** Rejected for a 1600 px-class window; reopened above it (Section 5.5).
- **TEC-21** **Persistent thumbnail cache:** Rejected (Section 5.2).

## 4. Multi-Instance Isolation & File Locking Strategy

- **LCK-01** Different folders may be culled at the same time in independent processes. Two instances MUST never cull the same folder.

1. **LCK-02** **Process independence:** Each instance owns its runtime, memory accounting, queues and pools. CPU, disk bandwidth and GPU are shared hardware, so per-instance limits must leave system headroom.
2. **LCK-03** **Folder identity:** Resolve aliases with provider/native directory identity and canonical location where available. A volume identifier can help with removable media but is not mandatory or always available. Do not reuse state for different media only because a mount path is reused. Uncertain remount identity needs confirmation, never a guessed merge. A Windows volume root that reports file index 0 (FAT32/exFAT) is identified by its volume serial alone; a zero index anywhere else is refused. On FAT and exFAT the file index is the directory-entry position, so renaming a folder to a longer name can change its identity.
3. **LCK-04** **Exclusive ownership:** Take an OS-held exclusive lock before local database initialization or recovery. Hold it for the folder session. Keep coordination files in local storage so read-only sources work. A leftover lock file is not evidence of a live owner; the OS lock is authoritative and releases after a crash.
4. **LCK-05** **Conflict response:** Refuse the second editing session with: "Another instance is working on the same directory." Concurrent SQLite writers are not the solution.
5. **LCK-06** **Transfers and exports:** Take destination-folder ownership before changing its files or database. Use deterministic lock order, or fail without blocking indefinitely. An operation on its own source folder reuses the held lock.
6. **LCK-07** **Limits:** This coordinates TurboCull instances of one local user only, not other applications or other machines. Revalidate file identity/version and destination collisions at mutation time. No network-wide locking in v1.
7. **LCK-08** **Directory scope:** Desktop v1 scans and edits photos only in the selected directory. A parent and a child can hold separate locks and databases. Reading a child through a provider does not authorize recording its photos in the parent session. Going to another folder is always an explicit user action, never automatic at the end of the current folder; at the end, the viewer offers to open another folder or stay. Switching folders does not merge retained decisions. A future recursive mode needs overlapping-ownership and retained-state reconciliation first.

- **LCK-09** A stable folder-session key selects local recovery state. A separate process/job identifier names a running operation. Do not mix them. Inside the owning session, SQLite WAL allows readers beside one serialized writer, with a configurable busy timeout.

## 5. Memory Management & Dual Sliding Window Architecture

- **PRV-01** Keep separate scaled-preview and grid-thumbnail caches for the current folder, each with a byte budget and bounded decode concurrency. Never retain or prefetch images of another folder. Dropping a cache reference does not guarantee that an in-flight decoder or GPU command has released its allocation.

```text
[ UP TO 10 PREVIOUS ] <-- [ CURRENT PHOTO ] --> [ UP TO 10 NEXT ]
     scaled preview       scaled + optional       scaled preview
                           inspection image
```

### 5.1 Fullscreen Sliding Window

- **PRV-02** **Extent:** 10 previous, current, 10 next (both configurable), clipped to the current folder/result list. At the first photo this is up to 11 images; it grows to 21 at the eleventh photo when enough images exist.
- **PRV-03** **Startup:** Present the first image first; never wait for the rest. Fill the window in the background. Opening at a middle image may need both sides.
- **PRV-04** **Refill:** Moving to `N+1` evicts out-of-window entries and queues the new boundary. Do not copy image buffers to shift logical slots.
- **PRV-05** **Readiness:** Slots are queued, loading, ready or failed. A configured extent does not mean every slot is decoded. Jumps and slow reads never block the UI.
- **PRV-06** **Immediate navigation:** Show cached images at once. Start the latest uncached visible request with no trailing debounce. Cancel obsolete queued work; discard stale results by generation. Do not restart a waiting timer repeatedly.
- **PRV-07** **Correct targeting:** The displayed image, filename, rating and tag target always agree. While another image is pending, never apply a shortcut to an unseen target. Selection is by photo record, not list index.
- **PRV-08** **Scheduling:** Current target before lookahead; prefetch in the navigation direction; bounded resources. Under memory pressure, lower resolution or shrink the retained extent; never exhaust the process budget.
- **PRV-09** The 40-50 ms preview latency and 440-550 ms serial fill of 11 images are unverified hypotheses for profiling. They are not startup waits or guarantees.

### 5.2 Browser Grid Mode: Virtualized Thumbnail Matrix

**Tile geometry**

- **PRV-10** Default tile: a fixed **120 x 120** square, configurable. Every tile has the same size, whatever the photo orientation. Rejected: aspect-following tile heights, because they break grid tiling.
- **PRV-11** Fit the thumbnail *inside* the square with correct orientation and aspect ratio. Never stretch, never crop, never enlarge a smaller image. The remainder is **padding**: equal top/bottom for landscape, equal left/right for portrait, none for square. Padding is not image data and costs no memory. A small fixed gap separates tiles.
- **PRV-12** The tile is a layout choice, not a crop. A user with 3:2 photos may choose a wider tile; the decoded-size readout (below) informs that choice.
- **PRV-13** Padding is free; upscaling is not. A small embedded thumbnail is padded, not enlarged. So the tile stays fixed while the decoded source stays dynamic.

**Source selection per purpose**

- **PRV-14** The tile size is not the decoded size. The source is chosen per file and never hardcoded to the tile size. A camera's 110 x 80 embedded thumbnail is used as it is; a camera with only a large preview pays for that decode.
- **PRV-15** A RAW can carry several embedded JPEGs. Use the smallest one that serves the purpose:
    - **PRV-16** **Thumbnail:** smallest candidate whose oriented long edge covers the tile.
    - **PRV-17** **Viewer:** smallest candidate that covers the display fit.
    - **PRV-18** **Inspection:** the largest candidate.
- **PRV-19** Read each candidate's dimensions from its head before reading it whole: a bounded read of 16 KiB, and up to 128 KiB only for a file that frames nothing in the first block.
- **PRV-20** **Viewer framing rule:** a viewer source MUST frame the same picture as the largest embedded image. Aspect ratios must agree within **1 %** (ILCE-1 previews differ by 0.25 %). On a mismatch, use the next larger candidate; never accept it silently.
- **PRV-21** **Tile framing rule:** none. A tile is fitted with padding, so a maker-note image with its own shape (ILCE-1: 4:3 against 3:2 previews) is used as it is. Rejected: applying the viewer rule to tiles, because it discards the measured win.
- **PRV-22** When no candidate covers the purpose, or a candidate's head cannot be sized, use the largest embedded image. A probe that cannot read a smaller image is skipped and recorded in the failure log (Section 5.6); the largest image still serves the request.
- **PRV-23** **Reuse before decoding:** when the viewer already decoded a photo's skim image (current or nearby), derive the thumbnail from those pixels. A 120 x 120 decode from a large embedded JPEG costs almost as much as a viewer decode.
- **PRV-24** **Decoded-size readout:** count the embedded-image sizes decoded per purpose in this session. Show them in **Settings > Performance** with a line stating what the configured tile costs. A source near the tile size means the camera's small image is in use; a much larger one means none smaller exists, so a larger tile would not decode faster. Nothing is persisted.
- **PRV-25** **Allocation:** choose a supported DCT scale, then resize to the real thumbnail size. A fixed 1/8 scale is not a fixed-size thumbnail.

**Loading scope**

- **PRV-26** Load only what the user can reach soon: the **current view**, then **one next view**, then **one previous view** (both counts configurable, 0 or more). Never decode the whole folder by default.
- **PRV-27** A **view** = the number of tiles that fit the grid at its largest layout on the current monitor: window maximized, both side panes and collapsible controls hidden, current tile size and display scale. Toggling panes or resizing the window never shrinks the loaded range or forces new decodes. Recompute only when tile size, display scale or monitor changes.
- **PRV-28** The current view holds the visible rows (the displayed photo when the grid follows navigation). Visible tiles load first. The next view follows the latest scroll or navigation direction.
- **PRV-29** When the position moves on, drop queued requests for views that are no longer current or adjacent. A running decode finishes and is kept if it fits.

**Retention and budget**

- **PRV-30** Keep decoded thumbnails after they leave the loaded views. Evict nothing until the cache reaches its count limit (initially **5,000**) or byte budget. Then evict the least recently shown thumbnails outside the current and adjacent views. Never evict those views to make room; if the limits cannot hold three views, keep the current view first.
- **PRV-31** **Memory arithmetic:** 5,000 RGBA 120 x 120 buffers = 288 MB (RGB: 216 MB), before GPU copies, alignment, compressed data and temporaries. These are buffer sizes, not measured process usage.
- **PRV-32** **Budget:** default cache ceiling **1 GB**, configurable. Effective allocation = the smaller of the ceiling and a safe allowance after headroom for the OS, other applications, scaled previews, inspection, uploads and jobs. Never use all reported available RAM. Do not double-count shared-memory GPU allocations; still track their real cost.
- **PRV-33** **No thumbnail database cache:** decoded thumbnails are never written to SQLite or any persistent store. They live only in the bounded memory cache and are rebuilt from the camera's small embedded images. Rejected: a persistent thumbnail cache, because reference tools' caches degrade badly past a few thousand entries, which is the problem this project avoids.

**Optional whole-folder loading**

- **PRV-34** **Load all thumbnails of this folder in the background:** setting, **off** by default. When on, after the current and adjacent views load, the rest of the current folder loads at the lowest thumbnail priority, nearest to the current position first, pausing during rapid navigation. It never exceeds the cache limits and never evicts thumbnails to make room for its own. Selected folder only; never subfolders or parents.
- **PRV-35** **Ignore the thumbnail count and memory limits while loading this folder:** second setting, **off** by default. It lets a large-memory machine load every thumbnail without changing the saved limits. Before start, show the estimated memory (photo count x tile bytes) beside the option. It still keeps the safety headroom (Budget above): if available memory falls below it, loading stops and reports why. The extra thumbnails are released at folder close; nothing carries over.

**Workers, listing and drawing**

- **PRV-36** Thumbnails have their own bounded pool, sized from logical cores minus the Section 2.1 reservation, with a hard cap. While nothing is displayed (no visible decode, no review candidate, no rapid navigation), the pool uses every spare core. Neighbour previews keep priority while the user steps. With two or fewer logical cores, decode one thumbnail at a time.
- **PRV-37** **One listing, resolved by key:** list the filtered view's ordered photo keys **once**, in bounded pages across frames. Resolve every shown record (grid rows, current page, neighbour previews) from that listing by key. A page move or a distant jump costs one batched key lookup, not a re-query and re-sort of the folder (the measured cost was 37 ms p50 on the UI thread). `has_previous`/`has_next` come from the listing bounds. If the listing no longer matches the database (a photo deleted or re-identified underneath), never patch or guess: the authoritative query answers that move and the listing is rebuilt. Nothing replaces the listing on disk; nothing is invented for an unresolved photo.
- **PRV-38** **Virtualization:** draw and upload GPU textures only for visible rows plus overscan (initially three rows). Overscan does not decide what is decoded; the view counts do. Prune off-screen GPU textures independently of the CPU working set. No thumbnail blobs in SQLite.

### 5.3 Dynamic Resolution & Zoom-to-Decode Pipeline

1. **PRV-39** **Skim state:** choose a supported decode scale from the oriented embedded-preview size and the viewport in physical pixels, including display scale, for both width and height. Do not apply one fraction to 2 MP and 100 MP sources alike. The source is the smallest embedded image that covers the fit (Section 5.2).
2. **PRV-40** **Inspect trigger:** a zoom request or a dwell time requests more detail only when useful, and then **switches to the largest embedded image** (Section 5.2). That upgrade is costly (PRV-R2), so it never runs while skimming.
    - **PRV-41** Dwell MUST default to **1 s** and accept **0 ms** for an immediate request. Below **1 s**, warn that culling may slow and hardware and system load may delay the sharper image beyond the chosen time. *(1.8.16)*
    - **PRV-42** **No inspection decode while skimming or during a slideshow:** not from the dwell, a zoom, or an explicit full-detail request. Zoom while skimming magnifies the skim image. A pending detail request starts when the key is released or the slideshow stops; the dwell counts from then.
    - **PRV-43** Supported sizing policies: fixed pixel dimensions, a fraction of preview width/height, adaptive viewport/zoom. A 20% or 30% fraction is of dimensions, not pixel count.
3. **PRV-44** A pause MUST use the configured/adaptive level, bounded by preview detail, the inspection memory budget and GPU texture limits. Explicit full-preview resolution is available on request. There is no always-full-resolution setting. *(1.8.16)*
4. **PRV-45** **Stable framing:** texture upgrades MUST keep zoom, pan, orientation and framing. **Pin Zoom and Pan** in the fullscreen photo menu requires confirmation. Pin starts off and applies only within the current folder session. It carries the latest user-selected zoom relative to Fit and the centre as a fraction of each image axis. A display clamp MUST NOT change the pin. Unpinning MUST leave the current photo alone. Opening a different folder resets Pin and uses the configured initial view. *(1.8.21)*
    - Pinned RAW, standalone JPEG and HEIF use the full-detail viewer path. JPEG and HEIF use it even with Pin off. JPEG viewer and grid requests MUST reuse the version-checked source read when their work overlaps or the bounded read is still retained and the grid needs more than an embedded thumbnail.
    - Neighbours are prefetched into RAM, not uploaded speculatively to the GPU. Uploads use the viewer adapter without changing the saved graphics preference. Adapt the visible region to viewport and texture limits; a texture edge limit alone MUST NOT refuse a photo. Show Loading on a miss and an explicit error on failure, not a smaller substitute.
    - The slot request is **5–15** (default **5**, including the displayed photo), shared by all full-detail preview formats. Live memory can reduce the effective count below 5 without rewriting the setting. Account for retained pixels and in-flight work, reclaim speculative entries when headroom falls, and preserve the foreground reserve. Unknown memory disables speculation. Speculative worker concurrency is automatic and yields under CPU contention. *(1.8.28)*
5. **PRV-46** **Zoom and pan controls:**
    - **PRV-47** Zoom changes by steps, never straight to 100 % or full size.
    - **PRV-48** A step multiplies magnification (25 % step: x1.25 in, /1.25 out). Rejected: adding percentage points, because +25 points on a 106 MP fit near 8 % is a fourfold jump.
    - **PRV-49** Zoom step configurable, initially **25 %**. Buttons: full step. `+`/`-` keys: half step. Mouse wheel: quarter step per notch. High-resolution trackpad scroll: proportional to distance.
    - **PRV-50** Plain scroll over the photo zooms; it does not navigate.
    - **PRV-51** Each step keeps the image point under the pointer fixed when the pointer is over the image; otherwise the view centre.
    - **PRV-52** Mouse drag pans. While zoomed in, `Shift` + arrows pan by a configurable step (initially **10 %** of the visible area). At fit they do nothing, so they never navigate by accident.
    - **PRV-53** **Fit** and **100 %** are separate commands. `Z` toggles between the initial view and 100 %. Pinch works.
    - **PRV-54** Maximum magnification: 8 physical pixels per preview pixel.
    - **PRV-55** All zoom and pan keys are configurable shortcuts with conflict detection.
6. **PRV-56** **Initial view:** configurable; also selectable from **View** for the current photo. Options: **Best fit** (whole photo, never enlarged past 100 %; default), **Fit to window** (whole photo, small previews enlarged), **Fit width**, **Fit height**, **Fill window** (covers the viewer; edges cropped from view only), **100 %**, fixed **zoom %**. Views needing more pixels than the skim image follow item 2.
7. **PRV-57** **One inspection image:** keep a high-resolution inspection image only for the current photo. On navigation, release the previous upgrade; keep its scaled preview if it is still in the window. Bound upgrade work; discard late results; count transient decoder/upload allocations during replacement. One 50 MP RGBA8 image is about 200 MB.

### 5.4 Analysis Debouncing

- **PRV-58** Pause or defer focus analysis and histogram work while an arrow key is held (skimming) or while navigation exceeds a configurable rate. Resume for the current photo on key release or after the quiet interval. Set rate/delay defaults by profiling.
- **PRV-59** This policy never delays preview presentation or rating/tag persistence. Analysis results stay tied to the correct image and decode level.
- **PRV-60** Analysis runs on its own lane (Section 2.1). The photo appears at once; its histogram attaches when ready. A photo with no finished analysis of its own draws no histogram, never the previous photo's.
- **PRV-61** Background *preview and thumbnail* loading uses only the rate part: it pauses when the effective navigation rate (taps, paced skimming or slideshow) exceeds the rapid-navigation rate, initially **15 photos/s**. Skimming below that rate keeps loading the photos ahead, because they are needed then.
- **PRV-62** Machines with at most two logical cores may pause after every input.

### 5.5 JPEG Decoding Backends


- **PRV-63** The only decoder is libjpeg-turbo: well optimized, portable across all three desktop platforms, no GPU needed.
- **PRV-64** **Hardware JPEG decoder (D3D11VA, VideoToolbox, VA-API, nvJPEG): rejected for a 1600 px-class window; reopened above about 2048 px.** With the per-purpose embedded-image tiers (Section 5.2), every decode on the culling path at an ordinary window size is either cheap or off the critical path.
- **PRV-65** Guardrails if a hardware decoder is ever built: never a dependency; detect once; fall back and count failures; no cost when absent.
- **PRV-66** **Revisit condition:** sustained-navigation input-to-image p95 above the Section 2.1 tolerance on a machine where tile or viewer decodes dominate, or a supported camera whose previews cannot cover a normal viewer fit. The condition occurred for large viewports (above about 2048 px); the rejection is **kept** up to about 2048 px and **withdrawn** above it.
- **PRV-67** Options above 2048 px, in the owner's order of preference:
    1. **PRV-68** **Show the medium preview at once; refine later (adopted).**
        - **PRV-69** The **medium preview** is the largest embedded image smaller than the largest one, framing the same picture. It is learned from the first viewer decode whose fit no smaller image covered.
        - **PRV-70** Setting `LargePreviewMode`: `Ask` (default; prompt before decoding the full image), `MediumOnly`, `FullPreview`.
        - **PRV-71** The prompt appears when the viewer fit exceeds the medium preview by more than **25 %**. It has a "remember permanently" checkbox.
        - **PRV-72** An answer not remembered permanently lasts for the **folder session**. Copy, move, rename and identity choices keep it. Opening a folder asks again.
    2. **PRV-73** **Cap the viewer fit at the largest embedded preview and upscale.** Cheapest to build; visibly softer on 4K. Sharpness becomes a setting, not a surprise. Not built.
    3. **PRV-74** **Hardware JPEG decoder.** About 4-8x faster on this decode, at the cost of three backends and the guardrails above. Not built.

### 5.6 Failure Log

Nothing fails silently.

- **PRV-75** Record every failure: refusals, errors and internal skips that have no message. Never show a failure once in place and lose it.
- **PRV-76** "Every failure" includes: a copy, move, rename, conversion or database operation that was refused, could not start, stopped, or could not finish everything; and a photo whose identity stays unresolved until answered.
- **PRV-77** Not failures (shown where they always were, not recorded): a request refused only because setup is unfinished (out-of-range number, another job still running, a destination folder that does not exist yet), and a conversion the user cancelled.
- **PRV-78** Each entry holds: what failed, which photo or folder, when, and the repeat count. Group repeats so one broken camera does not flood the list. A later success **resolves** the entry.
- **PRV-79** Show the log behind a **Problems** menu item with an unread count. Opening the list clears the count.
- **PRV-80** Append the same lines to `problems.log` beside the settings file, so a failure can be attached to a report after restart.
- **PRV-81** Bounds: **500** entries in the app, **512 KiB** on disk (truncate, never grow past). Logging never blocks anything. A line that cannot be written is itself counted in the list.

### 5.7 HEIF/HEIC/HIF Photos

Real camera samples verify every claim; synthetic files test only the container rules.

**Files and pairing**

- **PRV-82** Supported names: `.HIF` (Sony), `.HEIC` and `.HEIF`, in any letter case. Root files only, as for RAW and JPEG.
- **PRV-83** A HEIF whose stem matches a root RAW is that RAW's **companion**, the same as a same-stem JPEG. It is not a photo of its own. It travels with the RAW in copy, move and rename (Section 10).
- **PRV-84** A HEIF without a same-stem RAW is a **primary photo**. Its sidecars are `<stem>.xmp` and `<name>.<ext>.xmp`, as for a JPEG primary.
- **PRV-85** A JPEG and a HEIF that share a stem without a RAW are two photos. A sidecar that both could own is refused as ambiguous; it is never assigned by guess.

**Identity and metadata (no native library)**

- **PRV-86** `metadata_hash` (Section 8.1) uses the fields of the HEIF `Exif` item.
- **PRV-87** TurboCull reads only the `ftyp` and `meta` boxes in the first 512 KiB and the bytes of the `Exif` item. The item is at most 512 KiB and must be stored at file offsets in the same file (`iloc` construction method 0). The reader is an independent implementation of the public ISO base media box layout; `kamadak-exif` parses the TIFF structure.
- **PRV-88** Discovery, identity, decisions, sync, copy, move, rename and XMP need no native library.
- **PRV-89** A HEIF without an `Exif` item has Unknown fields, the same as a JPEG without EXIF. Malformed boxes are invalid metadata: reported, and the photo is listed under a name key (Section 8.1).

**Pixels**

- **PRV-90** libheif decodes the primary image. It applies the HEIF transformations (rotation, mirror, clean aperture); TurboCull does not apply the EXIF orientation tag again.
- **PRV-91** Decoding is bounded by PRV-122..PRV-126 *(1.7.1)*: the image size is checked from the image header (edge ≤ 65,535 px) before the decoder allocates pixels. libheif decodes to 8-bit interleaved RGB; the viewer, grid and inspection resize first and convert colour afterwards. Grid tiles may use a HEIF thumbnail item when profiling shows a benefit.
- **PRV-92** **Loading:** the library loads once, on the first HEIF that needs pixels. Search order: the file named by the environment variable `TURBOCULL_LIBHEIF` (developers and tests); else `heif.dll` (Windows), `libheif.1.dylib` (macOS) or `libheif.so.1` (Linux) in the executable's folder, then the system search path. A library without every needed function counts as missing.
- **PRV-93** **Decoder missing or not loaded:** HEIF photos stay listed and can be rated, tagged, grouped and transferred. The viewer and grid show "HEIF decoder not available". Conversion reports each HEIF as failed with this reason and continues. There is no per-photo prompt.
- **PRV-94** **SDR colour** (BT.709/sRGB, Display P3, or an ICC profile): converted to sRGB, the same as a JPEG. 10-bit samples become 8-bit.
- **PRV-95** **HDR (HLG or PQ transfer, usually BT.2020):** shown **without conversion**, with the warning badge "HDR shown without tone mapping; colours are not correct". Conversion uses the same unconverted pixels and lists such files in the job report. Tone mapping is future scope (Section 15).
- **PRV-96** **Other colour** (linear or log transfers, DCI-P3 primaries and other code points) is refused with a colour error; it is never guessed. A HEIF with no colour information is treated as sRGB, as an untagged JPEG.
- **PRV-97** **Conversion** of HEIF follows Section 16.1: whole-folder conversion skips HEIF when RAW files are present, but selection-only conversion can include explicitly selected HEIF files. There is no automatic HEIF-to-JPEG conversion.

**Licence boundary (no GPL code in TurboCull)**

- **PRV-98** libheif and libde265 are LGPL-3.0-only. TurboCull loads the shared library at run time (`heif.dll` on Windows) with `libloading` (ISC). It never links libheif statically. No libheif header, source or generated binding is copied; the FFI declarations are written from the public C API documentation.
- **PRV-99** x265 and x264 (GPL-2.0-or-later) are **encoders**. TurboCull only decodes HEIF, so it never needs them. No TurboCull build, package or script builds, links or bundles them.
- **PRV-100** vcpkg enables x265 by default (libheif feature `hevc`). Install `libheif[core]` (port 1.23.5, where libde265 is a base dependency) or `libheif[core,libde265]` (later ports). The packaging script refuses any `x265` or `x264` library.
- **PRV-101** A package that bundles the libheif and libde265 DLLs also ships: the LGPL-3.0 and GPL-3.0 texts, their copyright notices, the exact versions and source URLs, and the right to replace the DLLs. TurboCull never pins a checksum that refuses a replaced DLL.
- **PRV-102** A user may replace the DLL with a libheif build of their own, also one built with x265 ([usage notes](contribute.md#for-users)). That build is the user's, under its own licence. TurboCull does not call its encoder.
- **PRV-103** Writing HEIF files is not planned. If it is planned later, the encoder must come from the user and is never bundled.

### 5.8 Any RAW Format and Lenient Loading



- **PRV-104** No RAW-specific library is used: TurboCull shows a RAW through its embedded JPEG previews. So every RAW format is handled the same way. A RAW fails to show only when it holds no embedded JPEG.

**RAW names**

- **PRV-105** A RAW is any file with one of these extensions, in any letter case: `3fr ari arq arw bay cap cr2 cr3 crw cs1 dcr dcs dng drf eip erf fff gpr iiq k25 kdc mdc mef mos mrw nef nrw orf ori pef ptx pxn raf raw rw2 rwl sr2 srf srw` (`RAW_EXTENSIONS`, core `discovery/format.rs`). Every rule that names "ARW" in this document applies to all of them (companions, conversion, rotate display-only, XMP).
- **PRV-106** The camera make and model are not checked. Rejected: the earlier "Sony ILCE-1 only" refusal; it blocked every other camera without a safety reason.

**Embedded previews** (core `preview/raw.rs`, an independent implementation from the public TIFF 6.0 and JPEG layouts)

1. **PRV-107** `JPEGInterchangeFormat` tags parsed by `kamadak-exif` (the verified ARW path).
2. **PRV-108** A walk of every IFD in the 512 KiB head: the IFD chain and SubIFDs, any TIFF magic number after `II`/`MM` (ORF, RW2), `JPEGInterchangeFormat` pairs, JPEG-compressed strips (compression 6, 7, 34892) and the RW2 `JpgFromRaw` tag. A strip is accepted only when its head is an 8-bit JPEG frame; lossless RAW data is never read whole as a preview. At most 32 IFDs.
3. **PRV-109** Only when steps 1-2 find no image of 128 KiB or more: a sequential scan of the first **32 MiB** for complete 8-bit JPEG streams (SOI to EOI, entropy data walked). It stops 2 MiB after the last stream found, at the end of the file, or at 16 streams. This covers containers that are not TIFF (CR3, RAF).

- **PRV-110** The existing candidate rules (smallest that serves the purpose, viewer framing rule) are unchanged; a candidate's size is bounded by PRV-122..PRV-125 *(1.7.1)*. The RAW header's orientation applies to its previews; an embedded orientation that differs no longer refuses the photo. Malformed EXIF or an ICC profile inside a preview is Unknown, not an error. A preview with no colour tag anywhere is assumed sRGB, as an untagged JPEG (Section 16.1).

**Colour and orientation caveats**

- **PRV-111** A JPEG or RAW preview with a colour-space tag other than sRGB and no ICC profile is shown as sRGB. The viewer shows the badge "Colour unverified". Rejected: the earlier refusal ("no colour profile").
- **PRV-112** An EXIF Orientation tag outside 1-8 (plain JPEG, or RAW header) is ignored: the photo is shown unrotated with the badge "Orientation tag is not valid". A RAW header tag out of range is not replaced by the embedded preview's tag. Rejected: the earlier refusal of the RAW, and the silent drop for a plain JPEG.
- **PRV-113** Each caveat gives one **Problems** entry per photo, when the photo is first shown or converted; showing it again adds nothing.
- **PRV-114** JPEG conversion converts these photos the same way and lists them in the job report (as HDR photos, Section 5.7).
- **PRV-115** Rotate still refuses a JPEG whose Orientation tag is out of range, because it writes the file.

**RAW metadata**

- **PRV-116** (core `discovery/raw.rs`) The 512 KiB head is parsed as TIFF; if that fails, the TIFF magic number is set to 42 (ORF, RW2) and up to 8 TIFF headers inside the head are parsed (CR3 `CMT` boxes, the JPEG inside a RAF). The first block that has a field gives it.

**Never fail to load for metadata**

- **PRV-117** Missing, empty or malformed metadata never stops a RAW, JPEG or HEIF from being listed, rated or viewed. A malformed text tag is Unknown; the other fields are still read.
- **PRV-118** A photo without capture time or camera model is listed under a **name key** (Section 8.1).
- **PRV-119** A plain JPEG's image is its first complete JPEG stream: data after the end marker (phone depth maps, trailers) is ignored for display and conversion. Such a JPEG is never copied byte-for-byte as a conversion output.
- **PRV-120** Unreadable EXIF or a malformed ICC profile in a plain JPEG is Unknown: the photo shows, and the profile is not applied.
- **PRV-121** Provider errors (missing file, permission, cancellation) still fail as before.

**Decode bounds from free memory** *(1.7.1)*

- **PRV-122** *(1.8.7)* Whether or not free memory is known, no fixed file-size or megapixel bound refuses a JPEG, HEIF or RAW embedded preview (viewer, grid, inspection, conversion, Rotate). The 65,535 px edge limit and allocation checks still apply. The RAW head scan stays at 32 MiB (PRV-109).
- **PRV-123** *(1.8.8)* A decode's share is (reported free memory − reserve) ÷ the decode workers that can run at once. The reserve is the thumbnail budget's reserve (Section 5.2 "Budget"). On Linux, free memory is the smaller of the host estimate and remaining memory at each visible finite cgroup limit. Zero headroom is a known value. Unreadable applicable limits make the estimate unknown.
- **PRV-124** A decode that needs more than its share still runs, but alone: other decodes wait until it ends, and a waiting decode stays cancellable where its caller can cancel. So at most one over-budget decode uses swap or the page file at a time.
- **PRV-125** *(1.8.7)* When free memory is unknown, TurboCull MUST report the probe failure and MUST NOT apply fixed photo-read or decode-size bounds. Cache bounds, decode scheduling and format and metadata safeguards remain.
- **PRV-126** When reported free memory is below the reserve, TurboCull shrinks its caches (thumbnail cache to its floor, neighbour previews to the current photo) and shows once per folder: "Low memory: photos may load slowly." It never refuses a photo for low memory.
- Sample maxima are not universal decode limits. Use bounded queues, cache eviction and admission budgets where an absolute bound is not known. Report the formats, sizes, platform and decoder used in any validation. *(1.8.28)*
- **PRV-127** *(1.7.2)* A very large photo is a JPEG or HEIF, or a RAW embedded JPEG, over 75 MP that the viewer decodes. A RAW with a smaller embedded JPEG of the same picture (the medium preview, Section 5.5) does not count. At the first very large photo of a folder session (shown or preloaded), TurboCull shows a dialog above the window, also in full screen: "This folder has very large photos (over 75 MP). They can load slowly." It has an **OK** button and a close button, shows once per folder, and never refuses or delays a photo.
- Accepted risk: a crafted file near 65,535 × 65,535 px can ask for about 17 GiB; the operating system may page heavily for that one photo.

## 6. Focus Peaking & Histogram

- **ANA-01** Implement the desktop peaking overlay in WGSL through `wgpu`. The GPU code belongs to the rendering layer. The core controls scheduling and image association without GPU/UI types. GPU use is a design choice, not a promise of lower battery use or a frame rate.

### 6.1 Analysis Pipeline

1. **ANA-02** Apply a small Gaussian pre-filter to reduce noise sensitivity.
2. **ANA-03** Evaluate a Laplacian edge response on the preview.
3. **ANA-04** Composite an overlay with configurable threshold, colour and opacity.

- **ANA-05** The 3 x 3 kernels and smoothing strength are initial choices to validate on supported hardware and samples. Peaking highlights edges, not a guaranteed focus plane; noise, camera sharpening, low contrast and downscaling affect it. The luma histogram describes preview pixels, not sensor headroom.

### 6.2 Controls

- **ANA-06** **Peaking:** hold `Spacebar` for transient display; `Shift + Spacebar` toggles. Colour, opacity, sensitivity and shortcuts are configurable.
- **ANA-07** **Histogram:** `H` toggles it, independently of peaking.
- **ANA-08** **Responsiveness:** prepare the current photo's peaking once navigation settles; do not wait for the toggle to start expensive work. Reuse ready results. While results are pending, keep input responsive and never show the previous photo's analysis as current.
- **ANA-09** **Histogram scope:** analyse the histogram on the background analysis class **only while its overlay is shown** (in fullscreen, only while that panel is revealed). Turning it on analyses the photo on screen from its decoded pixels, without a second decode. Finished histograms stay in a bounded per-session history (Section 2.1).
- **ANA-10** **Resource use:** apply Section 5.4 suspension; avoid recomputation. Validate integrated-GPU support. An analysis failure never blocks ordinary culling.

## 7. Configurable Burst Stacking

### 7.1 Time-Gap Thresholding Algorithm

- **STK-01** **Toggle:** `S` turns stack presentation on/off. Stored manual group membership stays.
- **STK-02** **Rule:** in capture order, append adjacent photos while their non-negative timestamp gap is within the threshold; otherwise start a new group. No photo-count or burst-duration limit.
- **STK-03** **Default threshold:** choose it from real supported-camera bursts, including the slowest burst modes and intentional pauses. The earlier two-second example is not a universal default. This is configurable time-gap grouping, not an adaptive algorithm.
- **STK-04** **Time evidence:** use `DateTimeOriginal`, optional `SubSecTimeOriginal`, and available timezone/offset. Never invent missing precision. Missing or incomparable timestamps leave grouping uncertain. Never substitute filesystem creation time as capture time. Manual grouping is available.
- **STK-05** **Persistence:** manual overrides survive rescans and setting changes. Rebuilding automatic groups never silently undoes manual work. UI sort/filter does not redefine stored groups. When sync or transfer merges the same stored group, the newer edit decides its collapse state and either side's manual-edit flag is retained. Different collapse states with the same edit time are a conflict, not a tie to break silently.

### 7.2 Stack Group UI & Interactions

- **STK-06** The **Keep flag** (tag) is a persistent on/off flag per photo, independent of the 0-5 star rating. Changing one leaves the other unchanged. **Selection** is temporary UI state that names the targets of an action; it is not the Keep flag.
- **STK-07** A group shows a horizontal header with a disclosure control (`+`/`-`), member count and selection state. A click on the header body selects/deselects the group. Clicking a collapsed cover selects the whole group. The disclosure control expands/collapses it in place without resetting the grid to the first row. Double-click on a collapsed group expands it.
  - Collapsed covers look stacked and show the highest rating and any Keep flag across all members, including filtered-out photos. **All** under the flag means every member is kept; **All** under the star means every member is rated, not necessarily equally. Expanded tiles show individual decisions and their zero-based position in the group.
  - While disclosure relists the grid, retained rows keep their previous cover or individual appearance until replacement rows are ready.
  - Fullscreen navigation and its filmstrip follow every matching photo in sort order without changing saved collapse states. The strip keeps its width even when only one thumbnail is available.
- **STK-08** `0`-`5` and `.` apply to the current selection. A selected group affects all members, expanded or collapsed. An individually selected photo affects only that photo. No Shift modifier. Show whole-group scope and mixed ratings/tags, also when filters hide some members.
  - Confirm a whole-group rating edit (including setting 0) only if the group has mixed ratings. Confirm a whole-group Keep toggle only if the group has both kept and unkept members. Check only the edited field, including on filtered-out members; cancelling leaves all decisions unchanged. Clearing a group decision is not undo.
  - Resolve selected group summaries and members in bounded requests, without capping how many groups can be selected.
- **STK-09** **Bulk tagging (`.`):** if any selected photo is unflagged, flag all. If all are flagged, clear all. Never invert each flag independently. Ratings stay unchanged.
- **STK-10** **Bulk rating (`0`-`5`):** set every selected photo to that rating, replacing mixed ratings. `0` clears stars. Keep flags stay unchanged.
- **STK-11** Each bulk tag/rating operation is one database transaction. Future history treats it as one undo/redo step and keeps each photo's own prior state (Section 15.1).
- **STK-12** Drag/drop of one or more photos into and out of groups, including extraction to standalone photos. Record these as manual overrides.
- **STK-13** Remember the selected child when a group collapses. On expansion, restore selection and scroll to that photo, and restore it in the embedded/detached preview. Keep group selection separate from the remembered child.
- **STK-14** **Ungroup Bursts** MUST remove groups made by **Group Bursts** in the open folder, regardless of the gap, filter or selection. Preserve manual groups and automatic groups whose membership was edited by hand. Verify affected members before committing. *(1.8.13)*

## 8. Metadata-Based Photo Matching

- **MAT-01** Match photos with minimal existing filename/header/EXIF attributes that discovery can recompute. Do not require a generated photo UUID. Never write an identifier into RAW contents. Never checksum whole source files. Initial support targets verified modern camera models; extend coverage with sample files, not assumptions.

### 8.1 Candidate Matching Key

`metadata_hash = Hash(canonical_encode(name_token, capture_time, capture_subsec, capture_offset, camera_model, optional_camera_serial))`

- **MAT-02** `name_token` is an embedded original filename only where its meaning and availability are verified for the camera format. Otherwise it is the current folder-relative filename.
- **MAT-03** Encode missing fields explicitly and field boundaries unambiguously. This hashes a small metadata tuple, not RAW contents.
- **MAT-04** Keep subsecond digits and known offsets. EXIF local time is not a UTC timestamp. Filename plus capture time is the baseline evidence; other fields improve matching.
- **MAT-05** Camera serial is optional; it may be disabled or absent. Camera model does not distinguish identical bodies. Exposure values can repeat across a whole burst; they are not a uniqueness tie-breaker.
- **MAT-06** **Name key**: when capture time or camera model is missing, the key is the same canonical encoding under the separate domain `turbocull-name-v1` (the metadata key uses `turbocull-metadata-v1`). The file name and every field that exists are still hashed. So a name key never equals a metadata key, and keys of photos with full metadata are unchanged. A name-keyed photo is listed, rated and transferred like any other. Residual risk, accepted by the owner: a name key cannot tell a reused file name from the same photo; same-path continuity (Section 8.2) then keeps the old decision. When a later scan reads full metadata at that path, the key changes and the photo goes through the identity choice (Section 8.2); its decision is never reused silently. Rejected: refusing such photos (phone portrait/manual-mode JPEGs and HEICs could not be culled).

### 8.2 Location Changes & Ambiguity

- **MAT-07** Store the matching key separately from the current location. The filename alone is not the primary key. Key equality is matching evidence, not proof that two files are the same photo.
- **MAT-08** **Same-path continuity (desktop v1 rule):** for a retained row at the same `relative_path`, a fresh supported-header scan that matches its full `(metadata_hash, relative_path)` key continues the record. Keep its rating, tag, stack and `updated_at`; refresh native version/size evidence. A changed native version, or a migrated row with no version, must first be revalidated by that scan before native edits. This accepts the residual risk that different photos at one path share the metadata tuple; neither version token nor key guarantees permanent physical identity.
- **MAT-09** **Unchanged-version reopen**: a scan does not read the header of a file whose native version equals the version stored for its row byte for byte. The row continues under its stored key, as if the header had been read again; exposure fields keep their stored values. Same evidence as the rename rule (Section 10.2 item 8), but stricter: every version part must match, including the Windows file index (a FAT/exFAT entry move re-reads) and, on Unix, the ctime. Windows also needs a non-zero creation time. The header is read as before when there is no stored version, the version differs, the row is `insufficient`, or the path has an unidentified-file entry or a pending identity review. A file rewritten in place with the same size, write time and creation time is not detected (accepted, as for the rename rule).
- **MAT-10** **Listing during a scan**:
    - **MAT-11** The scan runs on its own connection; the window keeps its session, so culling continues.
    - **MAT-12** Pass 1 confirms stored root records by the unchanged-version rule, with no photo bytes read; when the view's filter is active, records matching it come first. Pass 2 lists the folder and reads new and changed files.
    - **MAT-13** Only photos this scan confirmed (unchanged, existing or new) are listed or editable while it runs; they reach the window in batches about every 0.5 s. The displayed photo stays shown; the folder bar shows how many photos are still being checked and that new ones may appear earlier in the order. A rating meanwhile commits on the window's connection.
    - **MAT-14** A replaced file (changed key, conflict) or a companion is never listed during the scan. Missing-file reconciliation runs after the complete listing; then every reviewable photo is listed again.
    - **MAT-15** After a cancelled or failed scan only the confirmed photos stay listed until a complete scan; whole-folder actions (folder JPEG conversion, XMP **Whole folder**) refuse until then.
    - **MAT-16** Sync, Database actions, copy/move/rename, XMP and the identity choice wait for the scan.
    - **MAT-17** JPEG conversion of the open folder started during a scan is queued with its choices; the job strip shows "JPEG conversion queued (waits for the scan)" with **Cancel**; it starts when the scan completes; a cancelled or failed scan, or a folder close, drops it with a message (B3a, 2026-11-24 (f)).
    - **MAT-18** A folder or app close during a scan cancels it first and closes when it returns; nothing is lost. The confirmation state is connection-local (SQLite `temp`), never stored in a database file.
- **MAT-19** Never merge distinct paths on a hash match alone.
- **MAT-20** **Changed key at a reused path:** keep the prior decision and require an explicit, freshly revalidated choice:
    - **MAT-21** **Same Photo:** keep its decisions and edit timestamp under the new key.
    - **MAT-22** **New Occupant:** keep the old decision separately; start an independent unrated record.
    - **MAT-23** Folder-level resume confirmation is not this photo-level choice.
    - **MAT-24** **Apply to all**: offer both choices for all pending photo identities in the open folder, not only the visible page, filter or selection. Freeze the candidate scope before a second confirmation. State that **Same Photo** transfers saved decisions even if size or capture time differs; reused names can belong to different photos. Both choices archive previous decisions, not photo bytes. Several candidates at one path require individual review first. Recheck each candidate's saved state, live metadata key and native version before committing. Run in the background with progress and cancellation. Each photo commits independently: a failure or cancellation stops the job, reports the completed count and keeps all unfinished conflicts pending. Do not claim whole-job rollback.
- **MAT-25** **Managed renames/moves:** journal old and new locations/keys; update affected records in one transaction. A filename-derived key may change. Process the journal during synchronization so a stale snapshot does not recreate the old record.
- **MAT-26** **External renames:** recover only when remaining evidence identifies the photo uniquely. Without a stable embedded name or other distinguishing attributes, automatic recovery is not guaranteed. Never invent a mapping or silently inherit another file's decisions.
- **MAT-27** **Identical keys:** allow separately addressable records for files with identical candidate keys. Mark ambiguous/insufficient matches. Keep all competing ratings/tags until the user resolves them. Never force the user to split directories to keep viewing or rating.
- **MAT-28** Revalidate locations and file-version evidence before any file mutation. Unknown or malformed metadata stays Unknown; it never becomes a confident identity. A photo with Unknown capture time or model gets a name key (Section 8.1), not a metadata key.

## 9. SQLite Database Schema (`.turbocull.db`)

### 9.1 Portable Decision State

- **DB-01** The schema stores decisions and small supporting metadata, never image blobs.
- **DB-02** `relative_path` is a portable folder-relative locator. A filesystem provider resolves it to its own opaque reference.
- **DB-03** Keep `PRIMARY KEY(metadata_hash, relative_path)` and `relative_path UNIQUE` for desktop v1. The composite key allows identical matching keys at different locations; the unique locator prevents duplicate rows for one current file. Rejected: a generated database-only photo ID.
- **DB-04** These constraints do not prove that a reused path or matching hash is the same photo.
- **DB-05** Ambiguous cross-database matches go to the conflict record, never a destructive upsert.
- **DB-06** Base portable schema (pragmas, tables, indexes):

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS stacks (
    id TEXT PRIMARY KEY NOT NULL,
    collapsed INTEGER NOT NULL DEFAULT 1 CHECK(collapsed IN (0, 1)),
    user_modified INTEGER NOT NULL DEFAULT 0 CHECK(user_modified IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS photos (
    metadata_hash TEXT NOT NULL,
    relative_path TEXT NOT NULL UNIQUE,
    original_filename TEXT,
    capture_time TEXT,
    capture_subsec TEXT,
    capture_offset TEXT,
    camera_model TEXT,
    camera_serial TEXT,
    file_size INTEGER,
    iso INTEGER,
    aperture REAL,
    exposure_seconds REAL,
    focal_length_mm REAL,
    identity_status TEXT NOT NULL DEFAULT 'unambiguous'
        CHECK(identity_status IN ('unambiguous', 'ambiguous', 'insufficient')),
    presence_state TEXT NOT NULL DEFAULT 'present'
        CHECK(presence_state IN ('present', 'missing', 'moved')),
    rating INTEGER NOT NULL DEFAULT 0 CHECK(rating BETWEEN 0 AND 5),
    tagged INTEGER NOT NULL DEFAULT 0 CHECK(tagged IN (0, 1)),
    stack_id TEXT,
    stack_order INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(metadata_hash, relative_path),
    FOREIGN KEY(stack_id) REFERENCES stacks(id) ON DELETE SET NULL
);

CREATE TABLE IF NOT EXISTS xmp_sidecars (
    relative_path TEXT PRIMARY KEY NOT NULL,
    created_by_turbocull INTEGER NOT NULL CHECK(created_by_turbocull IN (0, 1)),
    purge_eligible INTEGER NOT NULL DEFAULT 0 CHECK(purge_eligible IN (0, 1)),
    last_written_digest TEXT,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_photos_rating ON photos(rating);
CREATE INDEX IF NOT EXISTS idx_photos_tagged ON photos(tagged);
CREATE INDEX IF NOT EXISTS idx_photos_stack ON photos(stack_id);
CREATE INDEX IF NOT EXISTS idx_photos_capture ON photos(capture_time, capture_subsec);
```

### 9.2 Edit Timestamps & Merge Policy

- **DB-07** `created_at` and `updated_at` are explicit UTC microseconds.
- **DB-08** `updated_at` changes on real decision edits, explicit ratings import, manual grouping changes and undo. It does **not** change on reads, exports, snapshots, metadata refresh, or copy/move/rename bookkeeping. Two edits in one session never get the same timestamp. Journal managed location changes separately.
- **DB-09** **Merge:** take the union of local and folder records. For confidently matched photos, the row with the latest per-photo `updated_at` supplies the decision. Paths and matching metadata follow the receiving folder; never import another folder's locations. Never pick a newer whole database, or replace one wholesale, before merging.
- **DB-10** A matching-key rescan of one local row keeps its decision timestamp; it is not a competing edit. Latest-`updated_at` applies only between confidently matched records from separate states. It never moves a decision between different photos because a path was reused.
- **DB-11** Identical rows merge idempotently. Equal timestamps with different decisions create a persisted conflict that needs explicit resolution; keep both candidates. Clock skew between devices is a known limit of latest-timestamp precedence. Exception: a managed copy or move into a destination asks its own job-wide question for equal-time differences (Section 10.3).
- **DB-12** Merge referenced stacks too, by their edit timestamps, preserving manual grouping. Resolve group-ID collisions without attaching unrelated members. Never discard a stack that retained photo rows still reference.
- **DB-13** Reconcile presence/location against the current folder inventory and the managed-operation journal. A missing file is not a command to delete its decision record. A stale location is not authority to move files back.
- **DB-14** If a path is reused for a different photo, keep the previous decisions in retained conflict/recovery state before registering the replacement. Path equality never authorizes inheriting decisions, and the unique-locator constraint must not destroy them.
- **DB-15** Sidecar ownership records merge conservatively: a merge never turns a pre-existing or externally modified sidecar into a purge-eligible one.

### 9.3 Local Control Records & Durability

- **DB-16** Persist locally: folder-session identity, last synchronized snapshot generation, pending sync state, operation journal, unresolved merge alternatives.
- **DB-17** Journals record old/new locators and companion relationships. Unresolved records survive crashes and block unsafe cleanup.
- **DB-18** Any portable-state change advances the synchronization generation, even when no decision timestamp changes. This is small control metadata, not a distributed sync system.
- **DB-19** Individual and group edits use transactions, a serialized writer and a bounded busy timeout. Report a decision as saved only after its local commit.
- **DB-20** `synchronous=FULL` is the local default. A configurable `NORMAL` option must state that committed changes can be lost on OS/power failure, although SQLite stays consistent. Application crashes and power loss are different guarantees. No setting protects against failed storage hardware.
- **DB-21** Keep portable schema/version information and migrations explicit. Local connection paths, process IDs and decoder caches are not portable photo identity. Backup/publication: Section 14.
- **DB-22** **Direct mode (Section 14.0):** the folder `.turbocull.db` is the working database. It uses the same pragmas (WAL, `synchronous=FULL`, foreign keys). Records that describe the folder (displaced decisions, retired locations, identity alternatives, unresolved conflicts) stay in the folder database. Operation journals describe this computer's unfinished jobs; they stay in the **local control store**, never in the portable database. "Report saved only after commit" applies to the folder database.
- **DB-23** **Portable schema v2**: `.turbocull.db` holds the decision tables (photos, groups, XMP sidecar ownership) and the folder-record tables (file versions, displaced decisions, unidentified files, identity alternatives, retired locations, equal-time conflicts). It holds no folder identity, synchronization state or operation journals; in direct mode these are in the local control store. Local-copy publication writes v2 with its own folder records empty, and carries from the folder database it replaces the displaced decisions, the retired locations whose key has no live row, and the equal-time conflicts whose photo still holds that edit time; the next scan rebuilds file versions, unidentified files and alternatives. Readers accept v1 and v2. *(1.8.3)* Every writable open of a folder database (culling open or scan, plain-job source and destination, copy/move destination during culling) migrates an older portable version to the current one under the lock, by one migration ladder; a reader that may not write the folder (Read-only source folder) reads the older file as it is. A newer version, or a file with a missing or extra table, is refused unchanged.

## 10. Recoverable Copy, Move & Rename

### 10.1 Core Policy & Platform Execution

- **XFR-01** The core owns selection, filename plans, companion bundles, operation journals, progress and database updates. Platform adapters own optimized copy, rename, flush and source removal. Use native filesystem APIs; never launch native copy dialogs.
- **XFR-02** **Same-filesystem move:** prefer an atomic native rename per file where supported. Do not copy RAW bytes needlessly. "Same physical disk" does not mean "same filesystem".
- **XFR-03** **Cross-filesystem move:** copy to a temporary destination; complete and verify it; flush and publish it. Remove the source only after the destination and its database state are safely recorded. Chunking is within a file; never delete source chunks while a partial destination is written.
- **XFR-04** **Copy:** prefer native copy/clone where available. Use platform callbacks for job control, or a buffered streaming fallback when needed. The **64 MB** copy buffer is an initial configurable default to profile, not a universal optimum. Bound aggregate buffers across concurrent jobs.
- **XFR-05** **Atomicity boundary:** a photo, its JPEG companion, XMP and database cannot be one filesystem transaction. Promise recoverable completion, not bundle atomicity. Never report a move complete while source removal or database updates are pending.

### 10.2 Transfer Plan & Recovery

1. **XFR-06** Take source/destination ownership, snapshot the selected file set, and resolve rename templates and collisions before mutation. Include RAW+JPEG companions and existing sidecars as a bundle. Never invent a companion when pairing is ambiguous.
2. **XFR-07** Persist a local operation journal before changing files: planned old/new locations, matching evidence, relevant decision records, companion members, completion stages.
3. **XFR-08** Copies write each destination to a uniquely owned temporary name. Check read/write completion and byte counts; revalidate that the source did not change; flush with the provider's capabilities. No extra whole-RAW checksum pass.
4. **XFR-09** Publish with no-overwrite/atomic operations where available. A prior existence check alone does not prevent races. Explicit replacement follows the collision policy and stays recoverable if interrupted.
5. **XFR-10** Merge the transferred photos' decisions and referenced stacks into the destination database, adjusting paths and group references. Never replace an existing destination database with a source snapshot. Never include unrelated source records. Copying state does not make its `updated_at` newer.
6. **XFR-11** Cross-filesystem moves: finalize the destination bundle and portable decision state before removing sources. Journal each source removal and retire its old location, so stale snapshots cannot recreate duplicate live records. Archive retired decisions where needed before a reused source path is assigned to another photo.
7. **XFR-12** Persist completion and reconcile source state. Recovery replays or resumes recorded stages idempotently. A crash after a native rename is reconciled from old/new locations. Keep incomplete journals until the user resolves errors.
8. **XFR-13** **Rename verification**: a primary that TurboCull renamed in place keeps its stored matching key, with no metadata read, when its file version under the new name matches the stored version except for the parts a rename may change (Windows file index, which on FAT/exFAT moves with a longer name; Unix ctime). Windows also needs a non-zero creation time, which a copy would not keep. Any other case reads the matching evidence again. After a rollback, refresh the stored native file version only for a restored primary verified against the journal and matching key. Report unverifiable photos for a rescan.

- **XFR-14** TurboCull-managed transfers carry the relevant database state automatically. A manual copy outside TurboCull leaves the database to the user; images plus rating sidecars cannot rebuild tags or manual stacks.
- **XFR-15** If a provider cannot guarantee completion/durability for safe source removal, keep the source and report an incomplete move, or offer copy only.
- **XFR-16** Cancellation removes only temporary files owned by that job. It never deletes published files or silently discards completed work.

### 10.3 Controls & Collision Policy

**Job controls**

- **XFR-17** Start, pause, resume and cancel. Show bytes/files done, current stage, throughput and errors. Coalesce progress at a configurable rate; 60 notifications per second are not required.
- **XFR-18** Progress bar and completion message show the active time (paused time excluded) and the average speed: copy and move show files/s and bytes/s; rename, XMP and conversion show photos/s only, because they count no bytes. Byte units are binary, as in Windows Explorer (1 KB = 1024 bytes). A running job shows a speed only after 0.5 s of active time. A job that stops to ask a question shows no time.
- **XFR-19** Pause by signalling, not a polling sleep loop. Native calls may cancel only at file boundaries. Use the buffered fallback where chunk-boundary control is required. Show non-interruptible stages honestly.
- **XFR-20** Database bookkeeping stays off the UI thread. An operation is not complete before its required database commit/publication. Bounded background work must keep ordering and recovery guarantees.

**Collisions**

- **XFR-21** Default: ask. One job-wide prompt lists every taken name before anything changes and offers **Skip**, **Overwrite** (copy/move/conversion only), **Rename** (adds `-1`, `-2` ...) and **Cancel**. The choice applies to the whole job; only Cancel stops it.
- **XFR-22** Never silently overwrite a source photo, companion or existing database. Validate the whole batch and companion naming together.

**Destination unavailable during copy/move**

- **XFR-23** If the destination becomes unavailable (offline, permission revoked, drive removed) during a transfer, pause the job and show a modal prompt: **Destination unavailable — Continue waiting or Cancel**. The prompt blocks further file operations in that job until answered.
- **XFR-24** **Continue waiting:** retry the destination at a short interval (initially **5 s**) and resume when it returns. After one Continue waiting, retries continue without asking again until the destination returns or the user cancels.
- **XFR-25** **Cancel:** stop at a recoverable boundary, remove job-owned temporary files, keep all completed outputs and source files.
- **XFR-26** Applies to copy and move. Rename is in place and has no separate destination.
- **XFR-27** A write error inside a staged destination file while the folder is still reachable (for example, write permission revoked) stops the job without the prompt: remove the staged file, keep and merge files already published, keep the sources.
- **XFR-28** A Cancel after the destination files and the destination portable database are published is too late. A move then finishes removing its sources, as Sync Now treats a Cancel after publication.

**Commands**

- **XFR-29** The **Tools** menu, the grid context menu and keys open one dialog per command: **Rename** (`R`), **Copy** (`C`), **Move** (`M`), **Convert to JPEG** (`J`, Section 16) and **Convert Timezone** (`T`, the Rename dialog with **Convert timezone** on). Each dialog has its options on the left and the **Name templates** help on the right. Selecting photos never adds rows to the main window.
- **XFR-30** Rename, Copy and Move act on the selection. With nothing selected, they act on the displayed photo (the selection of one).
- **XFR-31** The start button names the job: **Copy**, **Copy & Rename**, **Move**, **Move & Rename** or **Rename**.
- **XFR-32** **Rename** renames in place; no copy or move.
- **XFR-33** **Copy** and **Move** each have an optional **Rename** checkbox. On: the same naming controls as standalone rename. Off: source names are kept.
- **XFR-34** **Reuse saved decisions at destination** (off by default): local-copy mode only. Tick only when TurboCull state already exists for the same physical target folder.
- **XFR-35** **Destination decisions in direct mode**: when the target folder is writable and **Read-only target folders** is off, the job writes the transferred decision rows directly into the destination `.turbocull.db` under destination ownership. It creates the file when it is missing. No OS-local destination state and no publication step.
    - **XFR-36** Before any file changes, the preflight compares each transferred photo with a confidently matched destination row (Section 8). Identical decisions, or no destination row: write without a question.
    - **XFR-37** **Settling a matched row** (applies to direct-mode and local-copy destinations; "decision" means the rating and Keep mark, and group placement follows the decision that is used):
        - **XFR-38** A newer `updated_at` always wins, whatever the user chooses. An unedited destination row (never rated, kept or grouped) always takes the source decision.
        - **XFR-39** Only a different decision with the **same** `updated_at` is asked. One job-wide prompt **Different decisions found** lists those photos and offers **Use Source**, **Keep Destination**, **Keep Newest** and **Cancel**. The choice applies to the whole job. Cancel changes nothing.
        - **XFR-40** **Use Source:** the source decision, written as a new edit. **Keep Destination:** the destination row stays unchanged. **Keep Newest:** both combined without loss (the higher rating, and Keep when either side has Keep; for example 5 stars without Keep and 3 stars with Keep give 5 stars with Keep), written as a new edit; the destination group placement stays.
        - **XFR-41** The answer is stored in the journalled plan (plan version 5), so recovery settles the same way. A tie that appears only after the question (a source edit while files copy) uses **Keep Newest**. Older plans read as **Keep Newest**.
    - **XFR-42** **A destination photo that TurboCull cannot confidently match** is a different file with the same name, not a decision conflict. No conflict record is made. Its name always goes to the **Names already taken** prompt, which labels it "a different file with the same name", even when the dialog policy is preset to Skip, Overwrite or Rename. **Overwrite** replaces the file and uses the source decision with its own edit time; the destination record is retired. **Skip**, **Rename** and **Cancel** work as for any taken name. The import refuses such a row without an explicit Overwrite.
    - **XFR-43** A read-only or unwritable target uses the local-copy path below (destination OS-local state, then publication).
    - **XFR-44** OS-local state of an earlier folder at the target path is kept unchanged and not used; a writable target asks no earlier-state question. Unpublished OS-local decisions of the same target folder (Section 14.0 item 4) refuse the job before any change; the user opens that folder and merges first.
    - **XFR-45** A destination `.turbocull.db` that the job created is removed at close when no row was written to it (for example, the job stopped at a collision). Any row keeps the file.
- **XFR-46** **Earlier folder state at a destination path**: local-copy mode only. When this computer holds retained state for a destination path, but that state is bound to another physical folder (the earlier folder was deleted or replaced), the job changes nothing and asks **Keep Aside and Continue**, **Delete** or **Cancel** (Section 14.1). **Reuse saved decisions** never resumes it. The earlier state stays unchanged under a new name and is listed under **Local decision copies** (Section 14.4).
- **XFR-47** **Blocking failures**: a copy, move, rename, XMP job or JPEG conversion that could not start, failed, or stopped short of its plan (not by Cancel) opens a dialog with **OK**. Per-photo problems of a job that continued are not prompted; they stay in the job area and the failure log.
- **XFR-48** **Sync decisions, sidecars, and companions** checkbox on Copy and Move, **checked** by default, shown in the dialog beside collision policy and naming. Unchecked: only the selected RAW primaries and their decisions transfer.
    - **XFR-49** **Move:** decisions travel to the destination; the destination portable database is updated with them. Sidecars (`.xmp`) and rendered companions (same-stem `.jpg`/`.jpeg`, and `.hif`/`.heic`/`.heif` per Section 5.7) move with their RAW primaries.
        - **XFR-50** The moved photos' records are removed from the source database. The source `.turbocull.db` is republished without them; other decisions stay.
        - **XFR-51** When no decision remains in the source (for example, every rated photo moved and only unrated photos stay), remove the source `.turbocull.db`.
        - **XFR-52** A move never creates a source `.turbocull.db`.
        - **XFR-53** While any photo remains in the source folder, keep its OS-local database and portable `.turbocull.db` (subject to the rules above). Remove the OS-local database only when no photo remains. A move does not remove the OS-local copy while the folder is open; Section 14.3 removes it at close when nothing would be lost.
        - **XFR-54** **Direct mode source:** the moved rows are deleted from the open source `.turbocull.db` in one transaction after the destination is durable. The open session keeps the file. At folder close, a source database with no decision left is removed after its last connection closes. This applies only to a session in which a move, or the recovery of an interrupted move, removed sources; a folder that was only opened keeps its database. A crash before the close, or another connection open at close, keeps the file.
    - **XFR-55** **Copy:** merge the copied photos' decision rows into the destination folder's database (direct mode: the destination `.turbocull.db`; local-copy mode: the destination OS-local database, then publication). The source database is unchanged. Sidecars and JPEG companions are copied with their primaries.
        - **XFR-56** What travels: per-photo decision rows, not the database file. Each copied photo carries its rating, Keep flag, edit times and group membership. Its file version is re-read at the destination.
        - **XFR-57** What stays with the source: local-only rows describing the source folder (retired locations, displaced decisions, unidentified files, pending identity alternatives, operation journals) and sidecar ownership.
        - **XFR-58** A photo with an unresolved equal-time conflict refuses to copy. The user resolves it at the source and copies again. Copy does not carry pending conflicts or sidecar records without ownership.
        - **XFR-59** Rejected: whole-file copy of the source OS-local database, because it imports the source folder's history and sidecar ownership.
    - **XFR-60** **Rename Selected:** when the path changes (not only the filename), the same checkbox applies: update the folder's working database (direct mode: `.turbocull.db`; local-copy mode: the OS-local database) with new paths; rename sidecars and JPEG companions with their primaries.

**Close during active jobs**

- **XFR-61** *(1.8.0)* If the user closes the application while a copy, move, rename, sidecar or preview-to-JPEG job runs, intercept the close. If the user closes the folder (or opens another one) while a sidecar, rotate or identity-review job runs, intercept the close. Offer **Wait and Close**, **Cancel Closing** and **Force Stop Jobs and Close**. A copy, move or rename does not intercept a folder close or switch (XFR-69).
- **XFR-69** *(1.8.0)* **Copy, move and rename continue after a folder close or switch**. The job keeps its own folder session and lock. The folder's close cleanup (direct-mode checkpoint, local-copy final sync) runs when the job ends. Its questions (collisions, **Different decisions found**, earlier state, destination unavailable) stay reachable from the next folder. While it runs, opening its source or destination folder is refused. One culling copy, move or rename runs at a time; plain jobs run beside it (PLF-14, *(1.8.2)*).
- **XFR-62** **A JPEG conversion never blocks a folder close or switch**. It holds its own photo list and folder lock and writes no decision. The folder closes and the next one opens at once; the job strip keeps showing the conversion (with the converted folder's name) and its **Cancel**. While it runs, opening the folder it reads is refused: "JPEG conversion is still reading this folder; open it when the conversion finishes, or cancel the conversion." The application close still asks.
- **XFR-63** **Wait and Close** (application): start no new jobs; close after active jobs finish.
- **XFR-64** **Wait and Close** (folder): the folder never closes under the user. It stays open and culling continues. The job strip shows "When <job> finishes, you can open <folder>" (or "close this folder") with **Don't Close**. When the job ends it shows "<job> finished." with **Open <folder> Now** (or **Close Folder Now**) and **Stay**.
- **XFR-65** **Opening another folder during a scan** asks "Cancel the scan and open <folder>?" with **Cancel Scan and Open** and **Keep Scanning**. A cancelled scan keeps every decision; the next open scans the folder again.
- **XFR-66** **Fullscreen over a closed folder:** closing the folder leaves fullscreen first.
- **XFR-67** **Cancel Closing:** return to the application.
- **XFR-68** **Force Stop Jobs and Close:** request cancellation; wait for any non-interruptible native call to reach a journalled recoverable boundary; flush durable progress; remove only unfinished job-owned temporary files; close. Keep completed outputs. Never remove a move source early. If a recoverable stop cannot yet be confirmed, keep the application open and report the blocking stage; never claim the job stopped.

### 10.4 Shared EXIF-Based Naming & Destination Routing

**Scope**

- **NAM-01** Standalone batch rename for supported JPEG or RAW primaries and their unambiguously attached sidecars. It renames within the current folder only; no copy or move.
- **NAM-02** A recognized RAW+JPEG pair and its sidecars form one preflighted bundle. Refuse an ambiguous association.
- **NAM-03** Copy, move and preview-to-JPEG conversion reuse the same naming engine.
- **NAM-04** The configuration window shows available placeholders, formatting options and live examples for every resolved file and folder name before a plan applies.

**Placeholders**

- **NAM-05** Original/current stem, extension, capture date/time/subseconds, sequence number with padding/start value, and available camera/exposure fields. Missing metadata needs an explicit fallback or a validation error; never fabricate EXIF. Source renames keep extensions unless **File extension** (below) changes them; JPEG export sets its own.

**File extension**

- **NAM-06** One text box, pre-filled with the extension of the displayed or first selected photo. While the text equals that extension, or is empty, every file keeps its extension. Any other text is a custom extension. Only the name changes, never the file bytes. No format conversion takes place. While the text is changed, a short caution shows: the text is case-sensitive, and a new extension can change the default app that opens the files.
- **NAM-07** The rule applies to the primary photo file only. Same-stem companions (JPEG/HEIF next to a RAW, XMP sidecars) keep their extensions. Example: typing `ARW` renames `DSC1.dng` to `DSC1.ARW`; `DSC1.JPG` and `DSC1.xmp` keep their names.
- **NAM-08** A custom extension is used exactly as typed: letter case matters. One leading dot is allowed. It must be a supported photo extension (Section 5.8); any other text refuses the job before any change. It applies only to primaries of the same kind (RAW, JPEG or HEIF). Other primaries keep their extension, so a photo never gets a name of another kind.
- **NAM-09** A letter-case-only change (`.ARW` to `.arw`) passes through the job-owned temporary names, as a swap does. On a case-insensitive destination the new name still collides with an existing name in another case.
- **NAM-10** The choice is not saved. It resets when the folder closes, because a wrong extension is easy to miss.
- **NAM-11** **Convert to** (JPEG, JPEG XL, WebP, HEIC) is shown disabled until encoders exist. Copy, Move and Rename keep each file's format.
- **NAM-12** Limit: the `<name>.<ext>.xmp` sidecar form keeps its old name. After a custom change (`.dng` to `.ARW`) it no longer pairs with the photo by name.

**Date and time formats**

- **NAM-13** `{date}` is `yyyy-MM-dd`, `{time}` is `HHmmss`, `{datetime}` is `yyyy-MM-dd_HHmmss`.
- **NAM-14** `{date:FMT}`, `{time:FMT}` and `{datetime:FMT}` take a custom format, for example `{date:dd-MM-yyyy}` or `{datetime:yyyyMMdd_HHmmss}`.
- **NAM-15** Tokens: `yyyy`, `yy`, `MM`, `dd`, `HH`, `mm`, `ss`. Any non-letter text between tokens is copied as written.
- **NAM-16** A format with an unknown letter or with no token is a validation error. The template is refused before any file changes.
- **NAM-17** Timezone conversion applies before formatting.

**Destination routing (copy, move, conversion)**

- **NAM-18** Ask for a target root, a separate leaf-folder template and the output filename template.
- **NAM-19** **Missing target root**: before anything is written, one prompt lists every missing folder of the root path. **Create Folders** creates the whole path; the answer holds for the whole job. **Don't Create** asks again at once, because the job cannot run without the root: **Cancel Job** or **Create Folders and Continue**. Leaf folders under the root are created as needed without a prompt. Template errors refuse the job before the prompt.
- **NAM-20** The preview-to-JPEG dialog suggests capture date as `yyyy-MM-dd` for the leaf. Both templates stay editable with the shared controls.
- **NAM-21** A static leaf sends all outputs to one folder. A metadata variable resolves per input and may fan the batch out across sibling folders under the root (for example, different capture dates). Preflight and take all destination ownership in deterministic order before mutation.
- **NAM-22** A leaf must resolve to exactly one legal relative folder name under the root: never an absolute path, separator or traversal.
- **NAM-23** Standalone rename has no root or leaf control; routing to another folder is a move.

**Validation**

- **NAM-24** Legal names on the destination platform, reserved names, separators/path traversal, case-insensitive collisions, duplicate batch outputs, companion relationships. Handle swaps/cycles through journalled temporary names. Renaming changes filesystem locations and database mappings, never image contents. Conversion naming changes output names only.

**Direct renames**

- **NAM-25** A rename file whose new name (case-insensitive) is not the old name of any file in the same job takes its new name in one step, with no temporary name. Only swaps, cycles and letter-case-only changes use the temporary names. Validation above has already refused a new name held by a file outside the job and duplicate new names. The plan journal (version 6) records the direct mark per file; a decoded plan with a mark the planner would not set is refused. Recovery before every file left its old name rolls back: a direct file goes from its new name back to its old name only when the old name is free and the size is the planned size; otherwise both stay and a problem is reported.

**Convert timezone**

- **NAM-26** Optional **Convert timezone** checkbox, **off** by default, in standalone rename, copy/move destination naming, and preview-to-JPEG folder and filename naming.
- **NAM-27** When on, show **From** and **To**. Each side accepts a validated fixed `+/-HH:MM` offset **or** a named IANA zone from a bundled database. Try the offset form first, so a camera that recorded a plain offset keeps working. Match zone names case-insensitively and normalize them to the canonical spelling.
- **NAM-28** **Search:** a free-text field beside the bundled zone list, filtered case-insensitively by every whitespace-separated term (`new yo` finds `America/New_York`). A typed offset and a picked name are equally valid; the list is a convenience, not a constraint. The list is bounded; show the database version beside it.
- **NAM-29** **Offset in each zone row**: each zone row shows the offset the zone keeps now, for example `Europe/Berlin (UTC+01:00)`. A pick puts the whole row text in the box, offset included. Parsing reads the zone name from that text. The row offset is a guide; the conversion still uses the offset at each photo's capture instant. A shown offset that the zone never keeps (sampled every 15 days from 1970 to 2100) is refused as an unknown zone, because the name and the offset conflict. Typed text with a shown offset searches the list by its zone name.
- **NAM-30** A named zone resolves **per photo**, using the offset in force at that photo's capture instant, so one batch across a daylight-saving change names every photo correctly. A fixed offset never observes daylight saving. That difference is intentional.
- **NAM-31** **Prefill From:** only from the photo's own `OffsetTimeOriginal`, and only when it is a plain `+/-HH:MM` value. Never turn an absent value, zone name or abbreviation into a zone; a wrong guess would mis-date every generated name. Prefill once, when the option is first turned on; after that the user's choice stays. Nothing else derives a source zone.
- **NAM-32** Apply the conversion before formatting capture date/time placeholders, so a date that crosses midnight also routes to the converted leaf folder.
- **NAM-33** **Ambiguous or nonexistent local time:** when the **From** zone's daylight-saving transition makes the local time occur twice or never, refuse naming for that photo. The message names the zone, the capture time and (for a repeat) both candidate offsets. The dialog asks for an explicit `+/-HH:MM`. A photo whose template formats no date or time is not refused. The **To** side never needs this; an instant maps to exactly one offset.
- **NAM-34** The conversion changes generated names and routing only. It never rewrites EXIF, image contents, decision timestamps or stored capture evidence.

**Repeated name parts**

- **NAM-35** Applying `{date}_{time}_{name}` to a file already named that way must not produce `2026-02-26_145940_2026-02-26_145940_DSC08971`. **Don't repeat parts already in the name** is **on** by default for every naming path (standalone rename, rename at destination, conversion output names). Per file, before rendering:
    1. **NAM-36** **Already applied:** if the current stem equals the name the template would produce, keep the name and report it unchanged.
    2. **NAM-37** **Template wrapped around `{name}`:** render this photo's text before and after `{name}` (or `{original}`). If the stem already starts with that prefix and ends with that suffix, `{name}` uses only the middle part. Repeated runs are stable.
    3. **NAM-38** **Date/time already present in another format:** when the template adds capture date and/or time, remove a leading or trailing stem token that encodes *this photo's own* capture date/time in a common form (`YYYY-MM-DD`, `YYYYMMDD`, `YYYY_MM_DD`, `HH-MM-SS`, `HHMMSS`, `HH.MM.SS`, joined by `_`, `-` or a space) or in a custom format the template itself uses. The longest match wins. Allow **one second** of difference for subsecond rounding (the supplied ARW and JPEG sample names differ by one second). Never remove a token that does not match the photo's own capture evidence.
- **NAM-39** The live example shows the removed part and the result per file. The option can be turned off. `{original}` still resolves to the first filename TurboCull recorded, which avoids stacking for files TurboCull renamed. Collision, validation and journal rules are unchanged; detection only changes the value substituted for `{name}`.

### 10.5 Plain File Operations

*(1.8.0)* Copy, move, rename or convert a whole folder without culling it, and keep its `.turbocull.db` correct. An OS copy replaces a destination database instead of merging it.

**Scope and window**

- **PLF-01** **Tools > File operations** chooses a source folder and one job: Copy, Move, Rename, Copy + Rename, Move + Rename or Convert. There is no scan and no image in the window. If the source is the open folder, the culling commands run instead (Sections 10.1-10.4).
- **PLF-02** A plain job shows a status-only OS window: progress, speed, pause/play icons, **Cancel**, final report. The job strip and status window both pause and resume the individual job at safe boundaries. Paused jobs keep their folder locks. Culling continues in the main window. Closing the status window does not cancel the job. The job strip lists the job and reopens its window.
- **PLF-03** The job takes the lock of each folder whose files or database it changes. It is refused when one of them is open or locked, in this instance or in another one.
- **PLF-04** No filters: every supported photo in the source folder is part of the job, with its companions and sidecars as one bundle (XFR-06). Other files stay in place and are listed in the final report.

**Files**

- **PLF-05** Files change by native OS operations with the transfer safeguards: staging, no-overwrite publication, a move source removed only after its destination is durable (XFR-02 to XFR-04, XFR-08, XFR-09, XFR-16). The job reads no photo header and does not verify matching keys. The next culling open verifies file versions as usual.
- **PLF-06** **Rename** uses the Section 10.4 naming editor. Capture fields read each file's EXIF head once and do not store it. A template with no capture field reads no photo bytes.

**Database**

- **PLF-07** **No rename:** the source `.turbocull.db` rows travel unchanged by relative path. They include the open records of those photos (pending identity reviews, unresolved conflicts). A move retires the source rows (XFR-11).
- **PLF-08** **With a rename:** the source rows take the new names in the same journalled step (XFR-60), then travel as in PLF-07. With no source `.turbocull.db`, the job does no database work.
- **PLF-09** The rows merge into the destination `.turbocull.db`, which is created when missing (XFR-10). Both sides' decisions are kept. The database file itself is never copied over another one.
- **PLF-10** **Read-only source with newer local edits:** when edits saved on this computer (local-copy mode, Section 14.1) are newer than the folder's `.turbocull.db`, ask before any change: **Use Edits on This Computer** / **Use Folder Database** / **Cancel**. *(1.8.3)* The question needs a folder `.turbocull.db`; with none, the job does no database work and asks nothing. A portable v1 folder database is read without migration: common fields travel, no file versions.

**Conflict preflight**

- **PLF-11** Find every conflict before any file changes. Show them in one job-wide question with evidence per photo (both file names, size, capture time, rating, Keep). **Cancel** stops the job with nothing changed; no rollback is needed. *(1.8.3)* Size comes from the directory; capture time, rating and Keep come only from database rows (no header reads, PLF-05).
    - **PLF-12** **Same file name, different photo:** the Section 10.3 collision question (**Skip** / **Overwrite** / **Rename** / **Cancel**). *(1.8.3)* **Overwrite** of a name with a destination record retires that record (as XFR-42); the incoming row takes the name.
    - **PLF-13** **Same matching key at the destination (the same photo):** **Skip** / **Replace** / **Cancel**. A decision tie at equal edit time uses **Different decisions found** (XFR-39); a newer decision wins otherwise. *(1.8.3)* "Same photo" = a destination `.turbocull.db` row with the key the incoming row gets at its planned name. The matching key hashes the exact file name, so the same photo is found only at that planned name (with a rename, the template's new name). A Rename refuses a same-photo record with nothing changed; **Replace** is for Copy and Move only. Replace sets aside only the files at the incoming bundle's taken names (destination-only companions stay) and falls back to `-n` names as Overwrite does, also for a record with no file.

**Journal, recovery, queue**

- **PLF-14** *(1.8.2)* One plain copy, move or rename runs at a time; one that asks a question still runs. Another one asked for, and a **Finish** or **Roll Back** (PLF-16), waits in the job strip with **Cancel**; its preflight questions are asked when it starts, with the fields it was asked with. Waiting jobs start in the order asked. At most 100 jobs wait; the next one is refused with a message. A waiting Rename or Move waits while a conversion reads its source (EXP-38); the jobs after it wait too. Culling copy/move/rename jobs do not use this queue; they run beside plain jobs.
- **PLF-15** Each plain job writes its plan and stages to the plain-job journal (ARC-35) before any change. *(1.8.3)* Its folder database steps are journalled there too, and only there: a plain job writes no folder operation journal (XFR-07), because the culling recovery cannot replay a plain plan.
- **PLF-16** **Recovery:** at the next start, an unfinished plain job shows **Interrupted file operation** with **Finish** and **Roll Back**. Finish resumes the recorded stages idempotently. Roll Back removes job-owned temporary files and unpublished outputs and restores renamed names. *(1.8.1)* A copy's Roll Back keeps published copies. A move's Roll Back MUST put every file back in the source folder when that folder exists, without replacing a file; another file at an old name refuses it with nothing changed. When the source folder is gone, moved files stay at the target. A cancelled rename restores old names. A move source is removed only after its destination is durable. The journal stays until the user chooses. *(1.8.4)* A cancel stops a copy or move only before a photo's first file; a started photo finishes with all its files. A stop in the middle of a photo keeps the journal. Finish removes a move source only while its destination still holds the same bytes; otherwise it refuses with nothing changed.
- **PLF-17** **Convert** uses a separately chosen source folder (Section 16.1) and the concurrent-conversion rules EXP-48 to EXP-52.
- **PLF-18** *(1.8.2)* **App close with waiting plain jobs:** the close question (XFR-61) also offers **Close After Current Job**. **Wait and Close** runs every waiting job, then closes. **Close After Current Job** removes the waiting jobs (nothing changed) and closes when the running jobs end. **Force Stop Jobs and Close** removes the waiting jobs and cancels the running ones. Waiting jobs keep starting while the question is open.

<a id="11-optional-ratings-only-xmp"></a>

## 11. Optional XMP Interchange

- **XMP-01** SQLite is authoritative for culling state. No automatic XMP writing during culling, idle database sync or shutdown. **Selected photos** uses the displayed photo when nothing else is selected; **Whole folder** ignores the current filter. Switching scope keeps the XMP menu open. Choosing an action closes the menu and opens a modal confirmation (Section 13.1). Confirmed actions run as background jobs with progress and cancellation.

### 11.1 Export Ratings and Keep Flags

- **XMP-02** Write `xmp:Rating` values 0-5, including zero to clear stale external stars.
- **XMP-03** Write the Keep flag as `xmp:Pick`, not `photoshop:Urgency`. Do not export stack membership or processing settings.
- **XMP-04** Parse existing XMP with a structured XML API. Preserve unknown properties, namespaces and editor adjustments. Stage and publish updates safely; never alter image contents. Report parse failures; never replace the file with an empty sidecar.
- **XMP-05** Export the selection or the current folder, as explicitly chosen. Check image-to-sidecar naming and RAW+JPEG basename collisions before writing. Never overwrite a sidecar on an ambiguous association.
- **XMP-06** `xmp:Rating` is the common exchange property; it does not guarantee that every editor reads every sidecar. Validate named editor/file-type workflows (including metadata refresh, and proprietary RAW versus JPEG/DNG differences) before documenting compatibility.

### 11.2 Import Decisions & Rebuild Database

- **XMP-07** **Import Ratings and Keep Flags** and **Rebuild Database From XMP** show the target count and a **Continue** / **Cancel** confirmation. Scans never import sidecars.
- **XMP-08** Import `xmp:Rating` values 0-5 and `xmp:Pick` values `0` and `1` from unambiguously associated sidecars.
- **XMP-09** Missing fields leave their corresponding database fields unchanged.
- **XMP-10** Unsupported values, including `-1` (rejected), are reported and leave their corresponding fields unchanged. A valid rating or Keep flag can still be imported independently.
- **XMP-11** A changed rating or Keep flag is committed as a new decision with a new `updated_at`.
- **XMP-12** Import and rebuild leave groups and other unrelated fields unchanged.
- **XMP-13** Import and rebuild never write photos or sidecars. In read-only source mode they update the local working database; export and purge still require folder write access.

**Sidecar fields and ownership marker**

- **XMP-14** `xmp:Rating`: star rating.
- **XMP-15** `xmp:Pick`: Keep flag. `1` = keep, `0` = unflagged, `-1` = rejected.
- **XMP-16** `turbocull:updated_at` (`{https://turbocull.org/ns/1.0/}updated_at`): the ownership marker **and** the update time. It holds the same microsecond UTC value the database stores in `updated_at` (`utc_now_micros()`, strictly increasing per session), so the two compare directly. The name is chosen so no other application is likely to write or keep it.
- **XMP-17** Neither the marker nor a `CreatorTool` label proves that TurboCull created the sidecar. Deletion requires the database evidence in XMP-32 and XMP-35.

| ID | Situation | Behaviour |
| :--- | :--- | :--- |
| **XMP-18** | Sidecar TurboCull did **not** create | **Never delete it.** Add or update only `xmp:Rating`, `xmp:Pick` and `turbocull:updated_at`; leave every other byte. Writing the marker does **not** grant purge eligibility. |
| **XMP-19** | Created by another tool, later updated by TurboCull | Same: other fields untouched; not purge-eligible; never deleted. |
| **XMP-20** | Created by TurboCull, later given fields by another tool | **Never delete it.** Creation evidence is not enough when the contents are no longer only TurboCull's. |
| **XMP-21** | `xmp:Pick` is `-1` or a value TurboCull cannot represent | **Leave it exactly as it is.** TurboCull has no rejected state; writing `0` over `-1` destroys another application's decision. |
| **XMP-22** | Other fields | Never copied into the database; never rebuilt from it. They live only in the sidecar, which travels with the photos. |

**Conflict rules**

- **XMP-23** **Import:** a sidecar with no marker wins. When a photo has only fresh scan defaults, its creation timestamp does not compete with the sidecar. Otherwise, with a marker, the later timestamp wins, and a tie goes to the sidecar. **Rebuild** also prefers a sidecar with extra fields regardless of marker age. These rules do not detect every external edit.
- **XMP-24** **Export:** write the database rating, Keep flag and `updated_at`, subject to XMP-21. Preserve unrelated fields.

**Rebuild Database From XMP** (in the XMP menu, with a confirmation showing the backup location)

1. **XMP-25** Create a uniquely named SQLite backup beside the working database. In direct mode this is `.turbocull.db.backup-<id>` in the photo folder.
2. **XMP-26** Read ratings and Keep flags from matching sidecars using the rebuild conflict rule above.
3. **XMP-27** Restore the winning decisions in one transaction without replacing the rest of the database.

- **XMP-28** Rebuild does not reconstruct missing manual stacks, history or sidecar ownership records.
- **XMP-29** An unambiguous third-party sidecar can restore supported ratings and Keep flags even if TurboCull never wrote it.
- **XMP-30** Keep the pre-rebuild backup even when the job is cancelled after backing up.
- **XMP-31** Marker-free sidecars need no migration and are not proof of TurboCull ownership.

### 11.3 Ownership-Aware Purge XMP

Purge XMP is a required operation.

- **XMP-32** **Delete** a sidecar only when all are true: TurboCull has a trustworthy record that it created the file; its current bytes equal the last eligible contents TurboCull wrote; it holds nothing but the three TurboCull fields.
- **XMP-33** If a sidecar has a database record but is not eligible for deletion and contains an unambiguous TurboCull marker, remove only that marker when safe. Keep the rest of the file byte for byte. A digest mismatch against a previously eligible write revokes eligibility and leaves the file untouched on that run.
- **XMP-34** A sidecar with no marker has nothing of TurboCull's to remove; report it as kept.
- **XMP-35** Store the sidecar locator, creation ownership, purge eligibility and last-written content digest in the database. A `CreatorTool` label alone is not proof of ownership.
- **XMP-36** Never delete pre-existing sidecars or files modified by another tool. Leave sidecars without database ownership records byte-for-byte unchanged, even if they still carry a TurboCull marker, and report why.
  - Starting with a new database loses the proof needed for deletion. Re-exporting over existing sidecars does not restore that proof. A purge that strips a marker without deleting the file reports that the sidecar was kept.
- **XMP-37** Before an export updates an owned sidecar, compare it with the recorded digest. External changes revoke purge eligibility. A later rating update never makes preserved third-party metadata eligible for deletion.
- **XMP-38** Read and check candidates in a bounded background job with progress and cancellation. Revalidate immediately before removal. This costs I/O, especially on cards; no zero-cost claim. Advisory locks cannot prevent every external race.
- **XMP-39** Managed transfers carry ownership only with verified database/sidecar state. An uncertain merge never upgrades ownership or restores revoked eligibility.
- **XMP-40** Purge reports deleted sidecars, stripped markers and reasons for keeping other sidecars. It never changes database decisions or deletes photos.

## 12. Portable Filesystem & Job Contracts

- **FSJ-01** Design `FileSystemProvider` and job boundaries for desktop and future mobile from day one. Contracts are capability-aware; a path-only, mandatory-volume-ID interface is rejected. Exact Rust signatures are an implementation detail, validated against desktop and restricted mock providers.

| ID | Contract | Required behaviour |
| :--- | :--- | :--- |
| **FSJ-02** | **References and identity** | Opaque provider-scoped file/folder references; display names separate from identity; portable relative locators for database records. Optional stable folder/volume identity, with explicit uncertainty when unavailable. |
| **FSJ-03** | **Enumeration and metadata** | Bounded/streaming or paginated enumeration; cancellable metadata reads; Unknown where unavailable. The UI never waits for a complete folder scan. |
| **FSJ-04** | **Read access** | Bounded streams; optional seek/range-read capability; explicit handling of non-seekable providers. If a decoder needs seek, use an approved bounded staging strategy or report the limit; never read a whole RAW into RAM silently. |
| **FSJ-05** | **Write access** | Streaming staged writes, flush/close, collision-safe publish; replace/rename/delete only when supported and authorized. Never require a whole destination file as one byte slice. |
| **FSJ-06** | **Native operations** | Optional optimized copy/clone and same-filesystem rename, with documented atomicity, progress, cancellation, metadata-preservation and durability capabilities. |
| **FSJ-07** | **Permissions and lifetime** | Access grants/bookmarks/handles held for the duration of jobs. Revocation, disconnection, read-only state and expired references are recoverable errors. |
| **FSJ-08** | **Jobs and errors** | Cancellable bounded jobs, progress events, typed unsupported/permission/offline/collision errors, with no UI or GPU types in core. |

- **FSJ-09** Desktop adapters may use absolute paths, OS file identifiers and native copy APIs internally. Canonical paths and volume IDs are evidence, not a portable identity formula. `statvfs` is not a partition-UUID API.
- **FSJ-10** Mobile (Section 15): Android `content://` identifiers are opaque; they do not generally expose a volume serial or guarantee seek/rename. iPadOS security-scoped access needs correct permission lifetimes; it implies neither unrestricted access nor a stable volume UUID. Provider capabilities shape the operation plan; no backend must imitate a desktop filesystem.

## 13. Views, Filtering & Configuration

### 13.1 Browser, Preview Pane & Fullscreen

**Layout**

- **UI-01** Left to right: folder browser, resizable virtualized thumbnail grid, preview pane. Each side pane toggles independently. Hiding a side pane widens the grid; showing it restores its previous width where space permits.
- **UI-02** All three panes resize within sensible minimum widths. Dragging a separator changes only its two adjacent panes. Keyboard-accessible resize controls do the same.
- **UI-03** The grid has configurable thumbnail size/gap and visible rating/Keep indicators. Rating and tagging work in browser and fullscreen, including selected groups.
- **UI-04** **The grid pane holds thumbnails only**. Filter, sort and group controls are dropdowns on toolbar row 1; messages, scan counts, the selection summary and photo details are in the bottom status bar. Each status message and job result can be dismissed independently without clearing the problem history. A panel above the grid opens only for a pending photo-identity review or sync conflicts.
- **UI-05** **Rating and Keep marks**: one star filled with the rating colour and the number inside (1 red, 2 orange, 3 yellow, 4 green, 5 blue; no star for 0); Keep is a green flag. They are painted at the top right of each tile, the preview pane and fullscreen, inset from the border. The histogram sits at the bottom right so it never hides them. In touchscreen mode the preview pane and fullscreen show the touch rating rows instead (Section 13.6); grid tiles keep the mark.
- **UI-06** **Columns:** recompute from the width left after both visible side panes and controls: `max(1, floor((available_width + gap) / (thumbnail_width + gap)))`. Four/five columns without panes or two with panes are possible results, not hardcoded counts.

**Folder browser (navigation tree)**

- **UI-07** An Explorer-style tree with boxed `+`/`-` expanders. Show `+` only after a background check confirms a visible subfolder, without requiring the user to open the folder. There is no Locations dropdown.
- **UI-08** **Roots, in order**:
    1. OS library folders, detected from the OS (never hardcoded paths): Home/profile, Desktop, Documents, Downloads, Pictures, Videos, Music. Windows uses known folders (`SHGetKnownFolderPath`), which follows folder redirection. Linux uses XDG user-dirs. macOS uses the standard home folders.
    2. Drives/volumes. Windows: drives with media, labelled like "Volume (C:)". macOS: `/Volumes`. Linux: `/run/media/$USER`, `/media`, `/mnt` and `/`.
- **UI-09** **Single click** on a folder opens it for culling. Opening always goes through the folder-session flow: close the current folder (final sync; the local copy is retained when needed), then open the new one. It never discards pending local decisions.
- **UI-10** **Double-click** toggles expansion.
- **UI-11** Listings run in the background and list every subfolder; only the file system bounds the count *(1.7.3)*.
- **UI-12** An unreadable or unavailable folder shows its error, never an empty list.
- **UI-13** Hidden and system folders are skipped.
- **UI-14** The tree expands to show the open folder. The browser reserves one line above the tree for status messages. It stays blank when unused, and truncated messages show their full text on hover, so the tree never shifts when a message appears or clears.

**Path entry and folder picking**

- **UI-15** Every path field is a text field plus a **Browse** button. Browse opens the native OS folder dialog (Windows `IFileDialog`, macOS `NSOpenPanel`, XDG portal on Linux). The dialog can create a new folder.
- **UI-16** Every path entry is one shared definition: its hint, dialog title, file filter and kind are set in one place, so a change reaches every field.
- **UI-17** **Recent paths**: one list of the 15 most recently used paths, shared by every path field, newest first, without repeats. A click in a path field shows the entries of its kind (folders, or files with the field's extensions); a click on an entry fills the field. A path is remembered when the action that uses it starts (folder open, job start, settings file save/load, decisions copy save/merge). The list is local to this computer, in its own file beside the settings file; it is not part of the settings or of any photo folder.
- **UI-18** **Recent names and templates**: each folder-name and file-name box of the copy, move, rename and conversion dialogs keeps its recently used entries, newest first, without repeats. A click in the box shows the recent plain names of its kind (no placeholder). The **⏷** button beside the box lists the recent templates of its kind (with placeholders). Each list keeps at most 20 plain names and 20 templates per kind. An entry is remembered when a job starts. The lists are local to this computer, in `recent-templates.json` beside the settings file. Path boxes keep the **Recent paths** list above.
- **UI-19** **File > Open Folder** and a toolbar button open a folder through the native dialog, by the same open flow.

**Dialogs and prompts**

- **UI-20** Every dialog and prompt (Settings, Tools, Convert, Problems, Help, collision, XMP confirmation, close and publish prompts) is a native OS window. It opens centred over the main window, can move outside it and to another monitor, and resizes in width and height. Its lists grow with its height; contents scroll when it is smaller than they are.
- **UI-21** A prompt that needs an answer opens above the main window (always-on-top). After it has had focus and the user selects another window (the main window or another application), it becomes a normal window and can go behind them; its taskbar button brings it back. Moving or resizing the main window never moves or resizes a dialog or prompt. Its title-bar close button means Cancel; a prompt without a Cancel (publishing before close, large-preview choice, destination unavailable) has no close button.
- **UI-22** Dropdowns and context menus stay popups inside their window.

**Preview pane**

- **UI-23** Explicit show/hide; resizable docked width; detach to a native window (for another monitor); reattach.
- **UI-24** Shows only the photo. Zoom controls (Fit, 100 %, -, +, view mode, Full detail) float at its top left; the rating star and Keep flag at its top right. No file name or previous/next buttons (the grid shows them). Photo details (embedded size, capture time, model, exposure), zoom percent, detail decoding state and the rating-key target are in the status bar.
- **UI-25** Resize, hide and detach reallocate grid space and keep the current photo, selection and applicable viewer state.
- **UI-26** A detached preview is another presentation of the current photo, not a second inspection cache.

**Fullscreen**

- **UI-27** Arrow-key navigation. The rating and Keep indicator is the only always-visible element unless the user pins a panel. In touchscreen mode the touch rating rows and the side arrows are also always visible (Section 13.6).
- **UI-28** Every other control, panel and window auto-hides, including the filename and file-job status. The histogram stays shown while it is on.
- **UI-29** Panels, each Hidden / Auto-Hide / Pinned: top thumbnail filmstrip; right EXIF pane (ISO, shutter, aperture and configured fields); bottom status/controls strip (filename, navigation, rating controls, zoom/detail status); left **info bar**. Fullscreen status details have a fixed-height area separate from the controls, so a detail or error message cannot move **Exit Fullscreen**. The file-job status strip auto-hides the same way. When both bottom strips are visible, the file-job strip and its dismissible messages stay at the window edge, below the photo controls.
- **UI-30** Pointer proximity or keyboard focus reveals a panel. Panels float over the photo and never take image space. The filmstrip brings the current photo into view on reveal and navigation, and allows manual scrolling between changes.
- **UI-31** Each panel has a title (its drag handle) and a pin icon, highlighted while pinned. A pinned panel stays shown (still floating). Clicking the pin again returns it to auto-hide.
- **UI-32** Panels can be dragged anywhere for the session. **Reset Panel Positions** restores them.
- **UI-33** **Info bar:** the user's choice of file name, original file name (the name before a TurboCull rename, else the current name), capture date and time, camera, ISO, shutter, aperture and focal length. Fixed order; tab-separated; one row or split evenly over up to four rows (setting). Unknown values are left out.
- **UI-34** Each panel, including the info bar, has a background opacity of 0-100 %. Text and controls stay opaque.
- **UI-35** Configurable: hide delays, panel modes, opacity, info-bar fields and rows.
- **UI-36** Auto-hide never changes the photo/edit target and never traps keyboard focus. Dialogs that need an answer (collision, close prompt) never auto-hide.
- **UI-37** Show pending/failed loads in place of the image, and preview-resolution limits in the status strip. Never label a stale image as current.

**Command surfaces**

- **UI-38** Menu bar: File, Edit, View, Tools, Help.
- **UI-39** **Help menu**: three groups, alphabetical within each group.
    1. **Getting Started** (steps from opening a folder to conversion, with the current key bindings), **Keyboard Shortcuts**, **What TurboCull Saves Where** (the settings folder, local decision copies, each folder's `.turbocull.db`, XMP sidecars, converted JPEGs, and which commands change photo files; **Open** buttons for the local folders).
    2. For bug reports: **Copy Diagnostic Info** (copies plain text and shows it: version, platform, graphics adapter, settings version and sizes, HEIF decoder state, folder mode, the newest 20 problem lines; the window warns that problem lines can name folders and photos) and **Open Data Folder** (the folder with the settings and `problems.log`; disabled when the run has none).
       **Report a Bug** opens the [GitHub issue form](https://github.com/ratdon/TurboCull/issues/new?template=bug_report.yml) in the default browser. TurboCull does not attach diagnostics or make the request itself.
    3. **About TurboCull** and **Third-Party Notices** (the licence, and **Open Notices** / **Open Licences Folder** for `THIRD-PARTY-NOTICES.txt` and `LICENSES` beside the executable; a build without them says so).
    - Folders, files and links open with the system handler. Detected launch failures go to **Problems**.
- **UI-40** **Toolbar row 1:** frequent commands as painted icons with tooltips, then the **Filter** (funnel) and **Sort** icon dropdowns and the **Group** dropdown, separated from the commands.
    - **UI-41** Toggle buttons have two visible states: active (highlighted) and inactive (dimmed). The Filter icon is highlighted while a filter is active.
    - **UI-42** Each icon has its own stable colour, for muscle memory. A paired command shares one colour (Previous/Next; Open Folder/Folder Browser). The colour is lighter on a dark theme and darker on a light one. A disabled icon is grey.
    - **UI-43** The Folder Browser, Preview Pane and Fullscreen icons are visually distinct.
    - **UI-44** A dropdown stays open for several choices until a click outside it; opening one closes the others.
- **UI-45** *(1.8.5)* **Folder controls:** With a folder open, **XMP** MUST follow **Group** on the toolbar. XMP actions confirm in a modal window. The status bar shows the folder name before the photo position/count, with a separator. Folder input, activity, warnings and database controls share one reserved row below the toolbar. It scrolls on overflow so the panes below don't shift when a scan starts or finishes. In direct mode (Section 14.0) the database status and the **Database** menu (**Save Decisions Copy to Folder**, **Merge Decisions From File**, **Local Decision Copies**) are hidden unless **Show database actions in direct mode** is on (Settings, Advanced; default off). In direct mode **Save Decisions Copy to Folder** writes a dated copy of the folder's `.turbocull.db` as it is (folder records kept; it is a portable v2 file), and **Merge Decisions From File** commits the merge to the folder database. The synchronization controls (**Sync Now** and its key, **Cancel Sync**, saved-state note, **Discard Saved State**, pending-sync status, earlier-state dialogs) exist only in local-copy mode. After **Discard Saved State** the folder reopens; its short note may disappear with the reopen (no note that stays). The read-only source and target flags are in Settings (Advanced), not on the toolbar.
- **UI-46** **Status bar (bottom):** Dismissible errors and messages share an area above the folder and photo details, capped at three rows. Job progress and results have their own area in the normal window, capped at two rows. Both areas grow with visible content, scroll on overflow and take no space when unused. Long status messages wrap to at most three lines, with full text on hover. The first folder line shows the folder name, "Photo N of M" in the current sort and filter ("K of M selected" for multiple selections), position in the group and group position. The next line shows scan counts and saved state on the left and the selection summary with **Select all matching** / **Clear selection** on the right. Scan counts omit zero secondary counts and show the unchanged count only when some but not all existing photos were skipped. The photo row shows the displayed photo's details on the left and what the rating keys change on the right. Lines wrap rather than overlap.
  - Count matching photos before collapse. With Show Groups on, grouped photos also show the zero-based member position and one-based group position. Count groups in order of first appearance in the current sort and filter, excluding standalone photos. The three position displays can be hidden or reordered independently in Advanced settings, Status bar.
    - **UI-47** **User control**: Settings > Panes and fullscreen (Advanced) hides non-error messages and shows, hides and reorders each element of the folder row and the photo row. An element stays in its own row and on its own side (left or right); the order applies within that side. Errors always show. A row with every element hidden is not drawn.
- **UI-48** Selection-aware right-click menus for the folder browser, grid and preview. Fullscreen has its own image context menu: navigation, rating/tagging, zoom, analysis, panel visibility.
- **UI-49** Add commands as their workflows exist. Disable unsafe or unavailable actions with a clear reason.
- **UI-50** Context menus act on the displayed or explicitly selected photo records, never on an unseen pending target.
- **UI-51** No photo-delete command and no active history/undo command in v1.

**File-job status**

- **UI-52** A persistent bottom status area shows active preview-to-JPEG, copy, move and rename work.
- **UI-53** Preview-to-JPEG shows a determinate files-completed bar (the frozen input count is known), the current stage/file, cancellation state, and access to per-file failures.
- **UI-54** Changing folders never hides an active job or redirects its progress to the new folder.
    - In conversion and file-operation dialogs, optional inputs (such as sequence start and resize) keep their row space when hidden. Expandable sections and notices do not move the primary action buttons.

**Image geometry and selection**

- **UI-55** Apply EXIF orientation; respect aspect ratio; keep zoom/pan independent of decode resolution. Handle valid embedded profiles and display conversion in the rendering adapter. This is not a photo-editing module.
- **UI-56** Single and multiple photo selection and stack selection. Keep the visible-photo/rating-target invariant through loading, filtering, sorting and detachment.
- **UI-57** Explorer-style grid selection; no tile checkboxes:
    - **UI-58** Click: select only this photo and display it. Ctrl/Cmd+click: add or remove a photo. Shift+click: select the listed photos from the anchor (the last clicked photo, else the displayed photo) to this one.
    - **UI-59** The most recently selected photo is displayed. Removing a photo with Ctrl/Cmd+click keeps the display.
    - **UI-60** With no explicit selection, the displayed photo is the selection of one: its tile is highlighted, and rating keys and file tools act on it.
    - **UI-61** `Ctrl/Cmd+A` selects every photo in the view. `Esc` clears the selection (in fullscreen, `Esc` leaves fullscreen first).
    - **UI-62** Arrow keys display the previous/next photo and collapse the selection to it. At fit, `Shift` + previous/next extends the selection; a zoomed photo pans instead (Section 13.3).
- **UI-63** **Application icon:** one multi-size icon, embedded in the Windows executable and used for the window, shortcuts and packaging.

### 13.2 Filtering, Sorting & Navigation

- **UI-64** **Filter:** tagged, untagged or all photos, combined with a star condition: a star value 0-5 (0 = unrated) compared with `=`, `<=` or `>=`, or any. The Keep and star conditions always combine with AND. The Filter dropdown has a Keep section (All, Kept, Not kept), a Stars section (Any and coloured 0-5 values) and the comparison. Group counts and selection scope stay understandable when only some members match.
- **UI-65** **Sort:** ascending/descending by filename or available EXIF fields (capture time/subseconds, camera model, ISO, aperture, shutter speed, focal length). The Sort dropdown lists the fields; an up/down arrow at its top right sets the direction. Define stable tie-breakers and a consistent position for Unknown values; never guess missing metadata. Keep selection by record, not row number.
- **UI-66** **Group dropdown:** Group Selected, Ungroup Selected, then the burst gap (ms) and Group Bursts. It is available only with a folder open.
- **UI-67** **Before a folder opens** (2026-11-24 (b) plan, B0; bugs-2026-11-11 item a): Filter and Sort show on the toolbar with no folder open and during a scan. A choice made then is used by the first listing.
- **UI-68** **Remembered view**: the last used filter and sort order stay in effect across folders and restarts. There is no setting for this. They are local convenience state in `last-view.json` beside the settings file, never in the settings or a photo folder. A file that cannot be read or written is a problem entry; the window then uses the default filter and sort (read) or keeps the view for this session (write). The group presentation (`S`) is not remembered.

**Navigation**

- **UI-69** Manual by default. **Auto-advance** after rating/tag actions is optional, **off** by default, with **no default key binding**; users may assign one.
- **UI-70** When an edit changes filter membership, apply it to the visible photo and keep showing that photo until explicit navigation (unless auto-advance is on). A filter refresh never causes an unintended advance.
- **UI-71** After a change of sort, filter or group view, the grid scrolls to the displayed photo, also when the new view lists it in another row. At the end of the list the grid fills the available height with preceding rows. Navigation follows the displayed row as soon as it leaves the fully visible rows.
- **UI-72** **Grid row keys**: `Up` / `Down` show the photo one grid row before or after the displayed photo (the row width is the grid's current column count). Past the first or last row they show the first or last photo of the view. A displayed photo the view does not list moves from its sort position. The keys repeat while held (OS key repeat, not paced skimming), collapse a selection to the photo they show like the photo keys, and do nothing in fullscreen or while a changed-key review is open.

**Paced skimming**

- **UI-73** Previous/next MUST wait for the viewer to draw the selected photo, with Pin on or off. A tap moves one photo once ready. Ignore taps while Loading; do not queue them. A preview error allows a fresh tap, but not a rating. *(1.8.22)*
- **UI-74** Holding the key skims: after the **skim start delay** (initially **400 ms**, so a slow tap never becomes two steps), advance one photo every **skim interval** (initially **200 ms** = 5 photos/s; configurable in ms; minimum **50 ms**; no maximum).
- **UI-75** TurboCull paces this itself, independent of the OS key-repeat rate.
- **UI-76** An interval shorter than the rapid-navigation rate (below about 67 ms at the default 15/s) pauses background loading (Section 5.4). No inspection decoding while skimming (Section 5.3). Analysis waits for key release (Section 5.4).
- **UI-77** Held-key skimming MUST wait for each photo to draw. Count the interval from that draw and honor the initial start delay. Stop the hold on a preview error. There is no bypass setting. *(1.8.22)*
- **UI-78** Rating and tag keys pressed while skimming apply to the photo displayed when the key is processed, never to the next one.
- **UI-79** Optional **Skim faster** / **Skim slower** shortcuts (unbound by default) change the interval for the session by one step: **20 %** of the current interval, at least **25 ms**. The settings window holds the saved value.
- **UI-80** The same interval and controls drive the future slideshow (Section 15.2).

### 13.3 Default Configurable Keybindings

| ID | Key | Action |
| :--- | :--- | :--- |
| **KEY-01** | `0`-`5` | Set star rating (0 = unrated) on the selected photo(s) or group. |
| **KEY-02** | `.` | Toggle the Keep flag of the selection. |
| **KEY-03** | `Left` / `Right Arrow` | Previous/next photo in the active sequence; hold to skim (Section 13.2). |
| **KEY-04** | `Up` / `Down Arrow` | Photo one grid row up/down; first/last photo past the first/last row (Section 13.2). |
| **KEY-05** | `+` / `-` | Zoom in/out by half a zoom step around the pointer (buttons: full step; wheel: quarter step; Section 5.3). |
| **KEY-06** | `Z` | Toggle initial view / 100 %. |
| **KEY-07** | `]` | Rotate the displayed photo 90° clockwise (Section 13.5). |
| **KEY-08** | `Shift + Arrow keys` | Pan the zoomed image. At fit, `Shift` + previous/next extends the selection (Section 13.1). Mouse drag also pans. |
| **KEY-09** | `Ctrl + A` / `Cmd + A` | Select every photo in the view (fixed). |
| **KEY-10** | `Esc` | Clear the selection; in fullscreen, leave fullscreen (fixed). |
| **KEY-11** | `R` / `C` / `M` / `J` / `T` | Tools dialogs: Rename, Copy, Move, Convert to JPEG, Convert Timezone (Section 10.3). |
| **KEY-12** | `Spacebar` (hold) | Transient focus peaking. |
| **KEY-13** | `Shift + Spacebar` | Toggle focus peaking. |
| **KEY-14** | `H` | Toggle luma histogram. |
| **KEY-15** | `S` | Toggle stack presentation. |
| **KEY-16** | `F` on macOS; `F11` elsewhere | Toggle fullscreen. *(1.8.9)* |
| **KEY-17** | `Ctrl + O` | Open Folder. |
| **KEY-18** | `Cmd+R` on macOS; `F5` elsewhere | Scan Photos. *(1.8.9)* |
| **KEY-19** | `Ctrl + S` | Sync Now (local-copy mode only, Section 14.0). |
| **KEY-20** | `Ctrl + ,` | Settings. |
| **KEY-21** | `Ctrl + W` / `Ctrl + Q` | Close Folder / Quit. |
| **KEY-22** | `B` / `P` | Show or hide the folder browser / preview pane. |
| **KEY-23** | `Ctrl + ]` / `Ctrl + [` | Preview pane wider / narrower; with `Shift`, the folder browser. |
| **KEY-24** | `Ctrl + G` / `Ctrl + Shift + G` | Group / ungroup the selected photos. |
| **KEY-25** | `F1` | Shortcut help. |
| **KEY-26** | `Ctrl + Z` / `Cmd + Z` | Planned with future history support: undo the last rating/tag action, including a group action (Section 15.1). |

- **KEY-27** `Ctrl` is `Cmd` on macOS. Fullscreen and Scan Photos have the platform-specific defaults above. Every key above except `Esc` and `Ctrl/Cmd + A` is configurable; menu-only commands get default keys, and `F1`-`F24` and the named keys are accepted.
- **KEY-28** Shortcut configuration detects conflicts and distinguishes hold actions from toggles.
- **KEY-29** Group rating/tagging needs no Shift modifier.
- **KEY-30** History-backed undo/redo is future scope. The planned undo shortcut is inactive until then. It will never undo arbitrary completed filesystem operations.

### 13.4 Central Settings & Defaults

- **SET-01** Settings are centrally defined, validated, persisted and resettable. Every user-facing default is configurable. Implementation/safety constraints are not preferences that permit unsafe writes. Record effective settings with profiling results. The macOS shortcut-default change keeps settings version 20 and preserves saved shortcuts. *(1.8.9)*
- **SET-02** **Numeric input (whole application):** no sliders, drag-to-change numbers or increment/decrement buttons. Every numeric value (settings, conversion size and quality, sequence start, group gap, filter ranges, and similar) is a plain text field with its unit and its default beside it (for example `200 ms (default 200)`). Validate on entry. An invalid or out-of-range value is marked with the accepted range, keeps the last valid value in effect, and blocks **Save** or the action that uses it. Never clamp silently. Non-numeric choices stay checkboxes, radio buttons or lists. Command buttons such as zoom in/out are actions, not numeric inputs.
- **SET-03** **Settings window**: **Basic** and **Advanced** tabs at the top; Basic is the default and shows the rows most users set; Advanced shows every row of every section. Sections, named after what they change: Rating and culling, Photo viewer, Thumbnails, Panes and fullscreen, Text and icons, Touchscreen, Keyboard shortcuts (grouped), Copy move and JPEG, and (Advanced only) Folders and files, Focus peaking, Performance. Shortcut rows have an extra half-line of spacing, and key fields align with the first line of wrapped rows alongside the modifiers. Switching tabs changes what is shown, never the draft. The user edits a draft:

| ID | Button | Effect |
| :--- | :--- | :--- |
| **SET-04** | **Save** | Validate, write the OS-local default settings, then apply. |
| **SET-05** | **Save to File** | Write a chosen portable settings file; the default is not replaced. |
| **SET-06** | **Load from File** | Validate a chosen file into the draft; do not apply or overwrite defaults. |
| **SET-07** | **Reset** | Put factory values into the draft. |
| **SET-08** | **Close** | Discard unapplied changes. An already exported file is not undone. |

- **SET-09** Show validation and file errors without changing active settings or destroying the previous default/custom file. Show future feature settings as unavailable until their workflows exist.

**Settings version**

- **SET-10** Settings files carry a `version`. Older and newer versions MUST retain recognized settings, ignore unknown settings and use defaults for missing settings. *(1.8.16)*
- **SET-11** Every change to a settings field, default value or meaning raises the version. A test fails when the default settings change and the version stays the same.
- **SET-12** Loading MUST NOT overwrite the source file. Saving MUST write the current schema and omit obsolete settings. *(1.8.16)*
- **SET-13** Invalid recognized values or invalid documents MUST produce an error without replacing the file. *(1.8.16)*
- **SET-14** Missing shortcuts use defaults unless a default conflicts with a saved binding. Leave the conflicting default unbound and record it in Problems and diagnostic information. Preserve explicitly unbound shortcuts. **Load from File** follows the same rules without modifying the source. *(1.8.16)*
- **SET-15** After the first public release the version stays constant. A later major settings change then needs its own backward-compatibility decision.

**Defaults** (each row is a rule)

| ID | Setting | Initial policy/default |
| :--- | :--- | :--- |
| **SET-16** | Viewer window | 10 previous / current / 10 next, clipped to the current folder/result list. |
| **SET-17** | Thumbnail tile/count | 120 x 120 square, image fitted inside with padding; cache up to 5,000, byte-bounded; evict only when full (Section 5.2). |
| **SET-18** | Thumbnail loading | Current view, then 1 next and 1 previous view, sized from the largest grid layout on the current monitor; whole-folder loading off; its limit override off. |
| **SET-19** | Thumbnail memory ceiling | 1 GB, further limited by available memory after reserved headroom. |
| **SET-20** | Grid overscan | Three rows of drawn/uploaded textures; tune by profiling. |
| **SET-21** | Skimming | Start delay 400 ms; interval 200 ms (5 photos/s; minimum 50 ms, no maximum); always wait for draw; skim faster/slower unbound (step 20 %, at least 25 ms). *(1.8.22)* |
| **SET-22** | Rapid navigation | Above 15 photos/s; background preview/thumbnail loading pauses only then. |
| **SET-23** | Preview/inspection sizing | Adaptive viewport fit; fixed dimensions/fractions and explicit full-preview inspection available. |
| **SET-24** | Large preview | `Ask` (prompt when the fit exceeds the medium preview by more than 25 %); alternatives `MediumOnly`, `FullPreview` (Section 5.5). |
| **SET-25** | Preview loading | Advanced Photo viewer: 1 s dwell by default, accepts 0 ms; no inspection upgrade while skimming, in a slideshow or at fit in medium-only mode. Full-detail cache request 5–15 slots, default 5 (PRV-45). |
| **SET-26** | Zoom and pan | Zoom step 25 % of current magnification (buttons full, keys 1/2, wheel 1/4 per notch) around the pointer; keyboard pan step 10 % of the visible area. The PRV-45 pin is not saved. *(1.8.11)* |
| **SET-27** | Initial view | Best fit; alternatives Fit to window, Fit width, Fit height, Fill window, 100 %, fixed zoom %. |
| **SET-28** | Hide pointer in fullscreen after | 3 s (0-60 s; 0 = never; Advanced; settings version 17). Counts seconds without mouse or touch input (move, button, wheel, touch) in fullscreen; any pointer input shows the pointer again. Keyboard input does not show it. Never hidden outside fullscreen. |
| **SET-29** | Analysis suspension | Suppress on held-arrow navigation; rate/quiet-time defaults from profiling. |
| **SET-30** | Stacking threshold | Chosen from supported-camera burst samples, not a fixed two-second rule. |
| **SET-31** | Peaking | Configurable colour, opacity, threshold and shortcuts. |
| **SET-32** | Auto-advance | Off; no default key binding. |
| **SET-33** | Transfer buffer | 64 MB when buffered copying is used; bounded aggregate allocation. |
| **SET-34** | Transfer collisions | Ask, with explicit Skip/Rename/Replace. |
| **SET-35** | Database idle sync | Local-copy mode only: five minutes of inactivity, to an allowed writable destination; no XMP side effects. |
| **SET-36** | Read-only source / target folders | Both off: every folder is writable and opens in direct mode (Section 14.0). On: the folder uses local-copy mode. Advanced section. |
| **SET-37** | Show database actions in direct mode | Off. On: the **Database** menu and database status show in direct mode too. Advanced section. |
| **SET-38** | Local decision copies | Button **Local Decision Copies** in **Folders and files** (Advanced). Opens the same list as the Database menu: select copies and delete them after confirmation. |
| **SET-39** | Unsynced-session size prompt | 500 MB soft threshold; increase, or delete selected inactive sessions only with confirmation. |
| **SET-40** | JPEG export | Maximum longest edge 2048 px; keep aspect ratio; no crop; never upscale. Quality, naming and destination configurable. |
| **SET-41** | Touchscreen controls | Off. On: touch rating rows and fullscreen side arrows (Section 13.6). **Touch control size** 100 % (50-300 %, Basic); **Arrow transparency** 70 % (0-100 %, Basic); **Tap zone width** 15 % of the screen width each side (5-40 %, Advanced). Turning it on sets every Auto-Hide fullscreen panel to Hidden (Section 13.6). Section **Touchscreen**. |
| **SET-42** | Convert after folder open | Off by default: **Offer Convert Folder to JPEG when a folder with RAW files opens**. The saved choice persists. Off: conversion starts only from the toolbar or the Tools menu. Basic section, **File jobs**. |
| **SET-43** | Text size and icon size | 100 % each, 75-200 %, separate values (settings version 19; section **Text and icons**, Basic). Detail: SET-44 to SET-51. |

**Text size, icon size and font-relative boxes** (SET-43 detail)

- **SET-44** Text size scales every interface text style; painted text and the first size of each native dialog follow it. Icon size scales the toolbar icons, the Filter and Sort buttons, and the stars and Keep mark over the displayed photo. Neither changes the thumbnail tile or its badges (Thumbnail tile/count), the touch controls (Touch control size), or the photo's own zoom.
- **SET-45** **Font-relative boxes**: a size that holds text is a number of text units; one text unit is the applied Body text size (13 points at 100 %). Not in text units: the photo, the thumbnail tile image, touch slots (Touch control size), icons (Icon size), and spacing that holds no text (splitters, frame margins).
- **SET-46** Grid name rows under each tile follow the text size; the tile image keeps the Thumbnail size.
- **SET-47** Boxes sized in text units: the native dialog minimum size and the Convert and Tools windows' form and help panes (the dragged help width is kept in text units); dialog list heights, the Settings window, number fields and the timezone picker; the Open Folder field, toolbar menus, review and conflict lists, and job progress-bar and template-field reserves; the side-pane default widths, minimum and keyboard step (a chosen pane width is kept in text units, so it scales with the text size; the grid minimum stays in points); the folder-tree indent and expander, the review panel minimum height and the fullscreen EXIF panel width (the grid and viewer minimum heights stay in points: they hold tiles and the photo); the viewer histogram box, its label row and label font (its margin and plot inset stay in points).
- **SET-48** Status-bar rows have no fixed height and follow the text.
- **SET-49** Grid name rows (group header and file name) are 1.55 text units, never less than one button row (2026-10-31 (k)).
- **SET-50** A dialog's first size never passes 90 % of the monitor. Settings use aligned, borderless columns across groups. Long labels wrap within their column and parenthetical notes start on a new line.
- **SET-51** Until FB is done, a few remaining boxes keep fixed sizes and large text can wrap, scroll or be cut off.

- **SET-52** Worker counts, progress rates, read-only source mode, shutdown sync timeout and cache allocations are also settings. The JPEG maximum edge is configurable; upscaling is prohibited and has no enabling option. Set remaining numeric defaults from profiling; never scatter unverified constants.
- **SET-53** *(1.7.6)* **Graphics adapter** (Performance, Advanced; ; settings version 20): **Power saving** (default) or **High performance**. TurboCull asks the graphics driver for that kind of adapter when the window starts. A change MUST apply only at the next start; a Save that changes it says so. When the `WGPU_POWER_PREF` environment variable is set, it overrides the setting (developer use). Copy Diagnostic Info shows the adapter in use.
- **SET-54** *(1.7.7)* **Windows graphics API**: on Windows, TurboCull MUST choose a DX12 adapter before a Vulkan adapter, and a hardware adapter before a software one (WARP). SET-53 orders adapters within one API. Why: the Intel Vulkan driver 30.0.101.1340 crashed TurboCull while Firefox played video. The `WGPU_BACKEND` environment variable limits the APIs searched (developer use). macOS and Linux do not change.

### 13.5 Rotate



- **ROT-01** **Rotate 90° Clockwise** (toolbar, View menu, viewer context menu, key `]`) acts on the displayed photo. It is the only command that writes into a source photo file. This is a deliberate owner exception to "preserve original image contents", limited to the case below.

| ID | Displayed photo | Result |
| :--- | :--- | :--- |
| **ROT-02** | Plain JPEG with **no** EXIF Orientation tag (or no EXIF), height a whole number of coding-block (MCU) rows, writable folder | **Saved.** libjpeg-turbo turns the coded blocks losslessly (`Rot90`, perfect mode). No pixel is decoded or re-encoded. Every marker (EXIF, ICC) is copied. The result is staged beside the photo as `.turbocull-rotate-<pid>-<n>.tmp`, checked (turned size, same `metadata_hash`), then renamed over the source. The record keeps its decisions; its file version is updated as a rescan would. |
| **ROT-03** | JPEG **with** an EXIF Orientation tag (any value) | Display only. The owner's rule keeps such files unchanged. |
| **ROT-04** | JPEG whose height is not whole MCU rows, lossless-mode JPEG, unknown subsampling | Display only. A saved turn would cut edge pixels. |
| **ROT-05** | RAW (any Section 5.8 extension) | Display only. RAW files are never written. Auto-orientation from the RAW's own EXIF tag applies as before (Section 5.3). |
| **ROT-06** | HEIF/HEIC/HIF | Display only. Rotating HEIF pixels needs an HEVC encoder (x265), which TurboCull does not ship. |
| **ROT-07** | Any photo in a read-only folder | Display only. |

- **ROT-08** A display-only turn lasts only while that photo stays displayed. It is not stored, not synced and not applied to companions or conversion outputs. Each press adds 90°; four presses return to the start. Zoom resets to the initial view.
- **ROT-09** A saved turn runs as a file job. It is refused, with the file unchanged, while another file job, a sync or a conversion of the open folder runs, while interrupted file-operation journals exist, and when the file changed since it was listed.
- **ROT-10** Known limits of a saved turn: the EXIF thumbnail and the EXIF pixel-dimension tags are not updated.

### 13.6 Touchscreen Mode



- **TCH-01** Desktop touchscreens (Windows first) only. Mobile UIs stay out of scope. The mode is off by default; Settings > **Touchscreen** turns it on. Mouse, pen and keyboard keep working the same way in both states.

**Touch rating rows** (fullscreen, docked preview pane and detached preview)

- **TCH-02** They replace the single star and Keep flag of the top-right corner mark (Section 13.1). Place: the top right of the viewer, inset from the corner edge and below it. In fullscreen the inset is larger than the panel reveal distance (48 px), so a tap on a row never reveals the filmstrip or the EXIF pane.
- **TCH-03** Row 1: five stars, 1 to 5, left to right. Row 2: one Keep flag, under the 5 star.
- **TCH-04** Each star always shows its number. Unset: outline and number in the rating colour (1 red, 2 orange, 3 yellow, 4 green, 5 blue) over a dark translucent backing, so it is visible on bright and dark photos. Set: only the star of the current rating is filled with its colour (as the corner mark). Keep: green outline when off, filled green when on.
- **TCH-05** A tap (or click) on star N sets rating N. A tap on the star of the current rating clears the rating to 0 (unrated). A tap on the flag toggles Keep.
- **TCH-06** A tap changes the same target as the rating keys (Section 13.3): the explicit selection when there is one, else the displayed photo. The filled state shows the displayed photo. A decision is reported only after its local commit, as for the keys.
- **TCH-07** Targets are at most 44 px per star at 100 % **Touch control size** (one setting, 50-300 %, scales the stars, the Keep flag and the side arrows) and shrink to fit a narrow pane. A tap on a row never zooms, pans or navigates. The rows are hidden while no photo is presented and in identity review.

**Fullscreen side arrows**

- **TCH-08** A `<` on the left and a `>` on the right, centred vertically. They are drawn over the photo and never take image space.
- **TCH-09** Tap zone: the full height of the screen and **15 %** of its width on each side (Advanced setting, 5-40 %). A tap or click in the left zone shows the previous photo; in the right zone, the next photo. It follows the arrow-key rules (Section 13.2): the selection collapses to the new photo, and the photo/edit-target invariant holds.
- **TCH-10** A drag that starts in a zone still pans a zoomed photo. Only a tap navigates. A double tap is two steps.
- **TCH-11** **Arrow transparency** (Basic setting): **70 %** by default; 0 % is fully visible; 100 % draws nothing while the tap zones still work.
- **TCH-12** Arrow height: 15 % of the screen height, between 24 px and 96 px at 100 % **Touch control size**, both limits scaled by the size; never wider than its tap zone.
- **TCH-13** Floating fullscreen panels lie above the zones. A tap on a shown panel goes to the panel.
- **TCH-14** The docked and detached preview have no side arrows (the grid is beside them).

**Pinch and pan** (all viewers)

- **TCH-15** Two fingers pinch to zoom around their centre, within the normal zoom limits (Section 5.3). Two fingers moving together pan the zoomed photo. During a two-finger gesture the one-finger drag does not also pan.
- **TCH-16** With the mode off, an OS pinch still zooms (as before) around the pointer.
- **TCH-17** Manual check on a real Windows touchscreen is required before any touch claim.

**Hover panels in fullscreen**

- **TCH-18** Cause: a tablet that mirrors the screen (for example ASUS GlideX) sends a tap as a pointer move plus a click. The pointer then stays where the finger was, so a tap in a side zone also reveals the panel of that edge (EXIF, info bar).
- **TCH-19** Turning **Touchscreen controls** on sets every **Auto-Hide** fullscreen panel (filmstrip, EXIF, status strip, info bar) to **Hidden** in the settings. **Pinned** and **Hidden** panels keep their mode. Turning touch off changes no panel.
- **TCH-20** The user's later choice is respected: a panel set to Auto-Hide or Pinned again (Settings > Panes and fullscreen, the View menu or the viewer menu) keeps that mode while touch mode is on.
- **TCH-21** The fullscreen file-job strip has no pointer reveal in touch mode: it shows only while a copy, move, rename, XMP or conversion job runs. A finished job's note does not show it.
- **TCH-22** The touch stars and Keep flag have no hover tooltip in touch mode.

**Settings**

- **TCH-23** (section **Touchscreen**, Basic): the checkbox **Touchscreen controls**. When it is on, the section expands to show **Touch control size** and **Arrow transparency** (Basic) and **Tap zone width** (Advanced). When it is off, these rows are collapsed; their values are kept.

## 14. Local Sessions, Synchronization & Recovery

- **SYN-01** Source image contents are never rewritten for culling metadata. Use OS-appropriate app-data directories; never assume an internal NVMe drive or a Linux path.

### 14.0 Storage Modes



- **SYN-02** Sources and targets are writable by default. A writable folder therefore needs no OS-local working copy and no synchronization. The local-copy workflow stays for read-only folders; it is not deleted.

| ID | | **Direct mode** (default) | **Local-copy mode** |
| :--- | :--- | :--- | :--- |
| **SYN-03** | When | **Read-only source folder** is off and the folder accepts the database at open. | **Read-only source folder** is on, or the open-time write check fails. |
| **SYN-04** | Working database | `.turbocull.db` in the folder, WAL, `synchronous=FULL`. | OS-local database (Sections 14.1-14.4). |
| **SYN-05** | Decision saved | After the commit to `.turbocull.db`. | After the commit to the OS-local database. |
| **SYN-06** | Synchronization | None. No idle, manual or close sync. | Sections 14.2-14.3. |
| **SYN-07** | Operation journals | Local control store (Section 9.3). | OS-local database. |
| **SYN-08** | Main window | No database controls unless **Show database actions in direct mode** is on (Section 13.1). | Current database controls. |

- **SYN-09** **Read-only setting note**: when **Open folders read-only** is on, the folder opens in local-copy mode and the status bar says so: "\"Open folders read-only\" is on: decisions are kept on this computer until Sync Now (Settings > Advanced > Folders and files)". No `.turbocull.db` appears in the folder until Sync Now.

1. **SYN-10** **Ownership is unchanged.** Take the OS-held folder lock (Section 4) before the folder database is opened or created. Lock files stay in OS-local storage.
2. **SYN-11** **Open-time write check.** Open or create `.turbocull.db` in WAL mode in one transaction under the lock. A refused create, a refused write, or a failed WAL setup (locked card, permission, an unsupported filesystem) is not an error to the user: open the folder in local-copy mode, show the note "This folder cannot be written; decisions are kept on this computer until Sync", and show the database controls. Never create partial files: a create that fails leaves no `.turbocull.db`, `-wal` or `-shm` behind where the provider allows their removal.
3. **SYN-12** **Existing `.turbocull.db`:** validate schema/version (Section 9) and migrate under the lock (*(1.8.3)* every writable open, DB-23). An unrecognized or newer database fails closed: refuse to open it, leave it unchanged, and report it (the user moves the file out of the folder). No open choice is offered (TurboCull is unreleased, so only databases of the current versions are supported; local-copy mode refuses the file too). An open choice for such a file is future scope.
4. **SYN-13** **OS-local state of the same folder**: a direct-mode open never deletes an OS-local decision database. A user who switches a folder between read-only and writable keeps both databases; the OS-local one is not stale.
    - **SYN-14** **No conflict:** the OS-local database is kept unchanged and not used. It is listed under **Local decision copies**.
    - **SYN-15** **Conflict:** the OS-local database is bound to the same folder (same path and folder identity) and holds something `.turbocull.db` lacks: a decided photo row, stack or sidecar record that is not in it exactly, or unfinished work (an open journal, a photo review, displaced decisions, equal-time conflicts). The pending-sync flag alone is not enough: a copy that only merged the folder file is not a conflict. A copy that cannot be compared counts as a conflict. Ask before the open: **Merge Into Folder** (Section 9 merge with `.turbocull.db`, published under the lock as Sync Now does; the local copy is then marked clean and kept; the folder opens in direct mode) or **Cancel** (nothing changes). **Open Read-Only Instead** is future scope (plan only the write-enabled choices now); the user can still turn on **Open folders read-only** to resume the local copy.
    - **SYN-16** Fail closed: an unreadable, unrecognized or in-use OS-local database is left unchanged; a failed merge leaves the local copy pending and opens nothing.
    - **SYN-17** The user deletes copies they no longer need through **Local decision copies** (Database menu, and **Settings > Folders and files**, Advanced, so it is reachable in direct mode too). Deletion always asks for confirmation.
5. **SYN-18** **While open:** the `-wal` and `-shm` files exist beside the photos. Each edit commits to the folder database before it is reported saved. A failed commit is reported (Section 14.1 step 4); it never falls back silently to another store.
6. **SYN-19** **Close:** finish commits, run a `TRUNCATE` WAL checkpoint, return the file to rollback-journal mode (`journal_mode=DELETE`), close every connection. The folder then holds a single standalone `.turbocull.db` that a local-copy reader or read-only medium can open. A failed checkpoint (another reader still open) keeps the WAL beside the database (SQLite replays it at the next open) and is reported.
7. **SYN-20** **Removal while open:** a disconnected card keeps every committed transaction in the folder database or its WAL. Later edits fail and are reported; they are not queued in memory. Reopen after reconnection.
8. **SYN-21** **Limits:** no network shares (not planned; WAL needs shared memory on one machine). A folder copied by another program while open may copy a database without its WAL; TurboCull-managed copy and move are safe (Section 10).
9. **SYN-22** **Idle close**: after 3 minutes with no user input and no use of the window's database connection (a thumbnail or preview that arrives counts as a use), run the close of item 6 on the window's connection and keep the folder lock (it is on the local disk). No idle close while a folder open, scan, sync, file job, conversion or close is in progress, or while an unfinished scan limits the listing (that limit lives only on the connection, Section 8.2). The next database use reopens `.turbocull.db` with the folder identity check before and after and the open-time checks of items 2-3 (schema validation and the write check); its result is reported as for that action. A folder close while closed for idleness checkpoints nothing more, except after a move removed sources (the close reopens the file to decide on its removal, Section 10.3). A failed idle checkpoint is logged in **Problems**; the connection is closed either way, and SQLite replays a WAL left behind at the reopen. No drive keep-alive.
    - **SYN-23** **Failed reopen** (B4b): when the reopen fails (the folder is missing or is another folder, an I/O error, or a refused open-time check), nothing is written and the window stays open and usable. The folder bar shows "Folder drive not available" (the reason on hover) and **Retry**; **Problems** gets one entry per failure. The action that found it fails with that text; a refused rating or Keep keeps the photo shown with its saved decision. Until **Retry** succeeds, every database use fails at once with the same text and does not touch the drive again (no automatic retry, so a sleeping or removed drive is not polled each frame). **Retry** runs the reopen of this item again; on success the view is listed again around the shown photo. A folder close while the database is closed for idleness touches no file and succeeds also when the drive is gone (except after a move removed sources, as above).
    - **SYN-24** **Reopen off the window thread**: the reopen runs on its own thread. The action that needs it waits at most 2 s (the wait of the state reads of item 10). A reopen that has not ended by then refuses that action and every later database use until it ends, with nothing changed ("the folder database did not answer within 2 s ..."; the "Drive not responding" note of item 10 counts the reopen). A later frame adopts its end without another action: a reopen that succeeds clears that refusal text and lists the view again around the shown photo; a reopen that fails gives the failed-reopen state above. Only one reopen runs at a time. A folder close that must reopen the file (after a move removed sources) runs on the close thread of item 10 and waits for the reopen without a limit.
10. **SYN-25** **Database worker** ( (4) and ; plan B5; slice B5a): the window does not wait on the session database for review pages. One worker thread per open folder owns a second connection (both modes) and answers page loads; the window waits at most 50 ms for an answer, keeps the shown page otherwise, and adopts the answer to its latest load in a later frame (older answers are ignored). Its mailbox holds only the latest page request and the scan-listing changes of Section 8.2, applied in order; a new worker copies the window's listing limit, and a failed listing change stops the worker so no unchecked photo is listed. The worker connection is closed before anything that needs the session's connection alone (the idle close of item 9, the folder close, an open-time merge) and opened again at the next page load; that open is the reopen of item 9 after an idle close.
    - **SYN-26** **State reads:** the selection's ratings and Keep marks and a photo's sort position are read by the same worker, one read at a time, before any waiting page load. The window waits at most 2 s. A read that is not answered in time refuses the action and changes nothing: a filter or sort change keeps the old view and the selection ("View not changed: ..."), the shown page stays, and a refreshed value after a saved bulk edit is reported as not refreshed (the edit itself is saved). Other read errors keep their earlier handling.
    - **SYN-27** **Decision commits:** a rating or Keep change of the shown photo and a bulk change of the selection are committed by the same worker, on its connection, before any waiting read (so the next read sees it). A value shows as saved only after its commit returned. The window waits at most 2 s. A commit the worker has not started by then is withdrawn and refused; nothing was changed and the old value stays shown with the photo ("Decision not saved: the folder database did not answer ..."). A commit the worker already started cannot be withdrawn: it stays pending ("Saving the decision: ..."), every other decision edit is refused until it answers ("Not changed: the previous change is still being saved ..."), the idle close of item 9 waits, and its answer is adopted in a later frame: the shown decisions are read again from the database, whatever the answer was. A failed commit keeps the old value and reports the error.
    - **SYN-28** **"Drive not responding":** while the oldest page load, state read, decision commit or listing change sent to the worker has waited 2 s or more without an answer, the folder bar shows "Drive not responding" (on hover: how long it has waited; the window stays usable; the shown photos and decisions stay as they are). A read the window already gave up on still counts until the worker answers it. The note goes when the worker has answered every request. The idle close of item 9 does not start while the worker has an unanswered request, so it never waits on a stalled worker.
    - **SYN-29** **Folder close off the window thread:** the folder close (stop the worker, close the connection, the cleanup of Section 14.3) runs on its own thread. The window waits at most 250 ms; a close that ends in time shows its notice at once, as before. Otherwise the folder bar shows "Closing the folder" (hover: the folder name; the window stays usable) and the notice shows when the close ends. A folder open asked for during the close (field, browser, recent path, a reopen) waits and starts when the close ends, so the folder lock and the local copy are never shared. An app quit during the close keeps the window open until the close ends and shows a "Closing folder" dialog with **Quit Without Waiting**; that button quits at once (every committed decision is already in the database or its log; the next open checks the folder database). Implementation decision (owner may revisit): **Quit Without Waiting**, because a close on a drive that never answers would otherwise make quitting impossible.
    - **SYN-30** **Calls moved to the worker:** select all, the transfer preview, the identity review pages and choice, the conflict list, the bulk identity snapshot and the local-copy sync status.
    - **SYN-31** **Worker start:** the window thread only copies what the worker's session needs (no drive access) and the scan-listing limit of its own connection; the worker checks the folder identity and opens its connection on its own thread. While it opens, requests wait in its mailbox as for a stalled drive (the "Drive not responding" note counts the open). An open that fails is reported to every request it held ("the folder database could not be opened (...). Nothing was changed; try again"), and the grid shows it once instead of asking again each frame; callers keep what they show, as for an unanswered read. The next request starts a worker again.
    - **SYN-32** **Groups, conflict choices and the candidate check:** the group summaries and the members of selected groups are read by the worker with the 2 s wait of the state reads; a summary read not answered in time keeps the shown summaries. A grouping change (group, ungroup, drag and drop, burst grouping, collapse or expand) and a sync-conflict choice are commits with the rules of the decision commits: the worker rechecks the photos' file versions and writes; a change it has not started within 2 s is refused with nothing changed; a change it started stays pending ("Saving the change: ..."), every other change is refused until it answers, and its answer is adopted in a later frame (an unknown outcome lists the view again). The identity-review candidate is read as pending through the worker when it is selected; its arriving image is checked in memory against the selected candidate (exact path, hash and file version), and the choice rechecks it at commit.
    - **SYN-33** **Grid listing:** the grid's view index pages, the records of the rows it draws and the whole-folder warming blocks are read by the worker, one request at a time. A request waits as long as a page load (50 ms); otherwise a later frame adopts its answer and the grid shows "..." tiles until then, so a stalled drive never holds a frame. An answer for a view the window left, or records that may predate a decision edit, are ignored and asked again.
    - **SYN-34** **One-shot view lookups:** a grid row move from a photo the view does not list, the grid scroll to a followed photo, a restored group member, the neighbour previews after a settings change and the shown-photo check at the scan end are read by the worker, with the 2 s wait of the state reads. A lookup not answered in time changes nothing: the row move shows "Cannot navigate: ..." and keeps the photo, the neighbour previews stay empty, and the scan end lists the first page.
    - **SYN-35** **Preview checks:** an arriving preview, inspection image, nearby image or thumbnail is checked against the photo now listed in the window (exact key, path and file version), with no database call. The reader proves the file version before and after its read and the metadata hash; the worker checks the photo again at commit. A photo whose database row changed after the listing therefore shows its image, and an edit of it is refused until the window lists it again.
    - **SYN-36** **Lists the user asks for:** Select All, the whole-folder scope of an XMP job, the pages of the pending identity review, the **Apply to all** snapshot and the sync-conflict list (count and page in one read) are read by the worker, with the 2 s wait of the state reads. A list not answered in time keeps the shown list and the selection, shows the error where the list is, and opens no dialog. A review refresh that was not answered does not ask for the conflict list as well, so a stalled drive is asked once.
    - **SYN-37** **Reads drawn every frame:** the name and leaf examples of the file-job tools and the local-copy sync status (folder bar, idle sync, discard prompt) are read by the worker without blocking a frame. The window shows the latest answer; it waits at most the page wait (50 ms) and only while nothing is known yet; until the first answer the examples are empty and the bar shows "Database: checking status". The sync status is asked again at most once per second; the examples only after user input, so an untouched window does not keep the folder database open. A decision commit, a finished sync or job, the scan end and an identity choice drop the shown answers, so they are read again. A close that may sync first reads the sync status once through the worker with the 2 s wait; a read not answered in time closes without the final sync (local decisions stay saved).
    - **SYN-38** **Identity choice:** a Same Photo or New Occupant choice of the identity review is a commit with the rules of the decision commits: the worker checks that the candidate is still pending and that the file version is unchanged, then writes. A choice it has not started within 2 s changes nothing; the candidate stays selected and shown, and the error shows in the review field without a dialog, so the user can confirm again. A choice it started stays pending ("Saving the change: ..."), every other change is refused until it answers, and its answer is adopted in a later frame; the pending review list and the view are then read again, whatever the answer was.

### 14.1 Opening a Folder (local-copy mode)

- **SYN-39** In local-copy mode the OS-local database is the working durable store while a folder is open. `.turbocull.db` beside the photos is its portable synchronized state. Steps 1, 5 and 6 also apply in direct mode.

1. **SYN-40** Resolve folder identity and take exclusive ownership before initializing or recovering local state.
2. **SYN-41** Locate any retained local session and any portable database. Validate schema/version. Read a consistent state through SQLite APIs. Never overwrite a retained local database because an external copy exists.
3. **SYN-42** Merge their records (Section 9), reconcile journalled location changes, and keep unresolved alternatives. If neither database exists, create an empty local one and discover images incrementally. Never import XMP ratings implicitly.
    - **SYN-43** **Different native folder at an occupied path**: retained state bound to another physical folder is never resumed or merged by path. Ask once: **Keep Aside and Open** (rename it, unchanged, to `<path-hash>-<old-key>.sqlite` without replacing; it stays listed under **Local decision copies**), **Delete** (second confirmation) or **Cancel**. Only after its binding is validated and its lock is taken.
    - **SYN-44** **Same folder:** retained state resumes automatically, without a prompt. The status bar shows a note and **Discard Saved State** (confirmation; warns when unpublished).
    - **SYN-45** Fail closed on: an uncertain identity, a taken set-aside name, a set-aside state that is in use, or an unrecognized database.
4. **SYN-46** Commit rating/tag/stack changes locally even when the source is read-only or disconnected. Surface local persistence failures; never pretend unsaved changes are durable.
5. **SYN-47** On scans, mark absent files as missing. An incomplete listing, disconnected drive or permission error is not proof of deletion. Keep their decisions for recovery. Removing stale records needs explicit cleanup, never automatic purging on open.
6. **SYN-48** After a successful folder open, ask: **Convert Folder to JPEG in Background** or **Not Now**. Ask only when the setting **Convert after folder open** is on (default off) and the folder root may hold a RAW file. A folder whose root holds only JPEG and HEIF files is not offered conversion: they are not RAW and need no conversion. The toolbar and Tools menu still convert any folder. A root with more entries than one bounded look (20,000) or an unreadable root counts as "may hold a RAW".
    - **SYN-49** The configuration has target root, capture-date leaf suggestion, output filename template, optional timezone conversion, size/quality and collision policy (Section 16).
    - **SYN-50** It always covers the folder's complete supported-photo snapshot, never only rated, tagged, selected, visible or filtered photos.
    - **SYN-51** Opening another folder in the same application session shows the dialog again, prefilled with every value the user chose for the previous folder. Declining does not clear those values and never starts a job.

- **SYN-77** **Renamed folder databases:** After a complete direct-mode scan with photos, check for standalone renamed `.turbocull.db` copies, including OS-style names. Ignore SQLite sidecars and merge decisions only for verified root photo matches. Retain copies with conflicts or unmerged recovery or XMP ownership records. Report confirmed absent photo paths. Offer **Delete renamed databases** only when safe; **Cancel** keeps the copies without undoing the merge. **Clean up missing rows** starts unchecked. Deleting copies with absent rows requires checking it so those decisions are not discarded without consent. Recheck files and finish durable database writes before deleting copies. Read-only and incomplete scans must not merge or delete copies.

### 14.2 Database Synchronization (local-copy mode)

- **SYN-52** **Triggers:** idle synchronization (configurable; initially five minutes), manual **Sync Now**, and a final attempt at folder close/exit. These sync the database only; XMP is always separate.
- **SYN-53** **Snapshot:** use SQLite's backup API for a consistent standalone snapshot, including committed WAL state. Never copy only a live main database file and assume the WAL is empty.
- **SYN-54** **Merge/publication:** under destination ownership, merge external changes first. Prepare a closed standalone portable database with no dependency on omitted WAL/SHM files. Validate it, stage it on the destination filesystem, flush, then publish with atomic replacement where supported. Never replace a database while another connection writes it. If the provider cannot publish safely, keep local state and report pending sync.
- **SYN-55** **Atomic publish; cancellation rolls back**: the portable database publish is atomic for the whole folder. A cancel during publish (snapshot staged, replacement not complete) removes the staged file; no partial replacement occurs; the local database stays unchanged with all edits still dirty for the next sync. Report "Sync cancelled — no changes published". The portable state is either fully updated or fully unchanged. A cancel that arrives after publication is too late; the sync completes.
- **SYN-56** **Generation tracking:** record exactly which local generation a snapshot holds. Edits committed during a sync stay dirty for the next snapshot. Finishing an older export never marks the whole session clean.
- **SYN-57** **Read-only behaviour:** **Read-only source folder** (Settings, Advanced) prevents writes to that folder even when it is writable, and selects local-copy mode. Read-only, disconnected, full or failing media leave sync pending locally. The user may choose an explicit alternative writable destination.
- **SYN-58** **Close:** commit locally first. Attempt the final sync with bounded waiting and visible progress. Allow closing with pending local state retained. Never hang shutdown because a destination is unavailable.

### 14.3 Successful Cleanup & Failed-Sync Recovery

- **SYN-59** Delete a local session copy only when all are true: the session ended; the latest state is merged and durably published; no unresolved journal/conflict depends on local-only data; all SQLite connections are closed. Close/checkpoint and clean SQLite auxiliary files through the normal lifecycle.
- **SYN-60** An idle or manual sync never deletes the active working database.
- **SYN-61** A failed final sync keeps the local database, its pending journals and sync metadata.
- **SYN-62** After a crash or reconnect: retake the folder lock, reopen local state, reconcile operations, and merge both databases per photo. Never choose one whole database by a single timestamp.
- **SYN-63** Recovery guarantees cover locally committed decisions, subject to the configured SQLite durability and real storage behaviour. No absolute "no data loss" claim covers uncommitted edits, power loss under weaker settings, or failed storage.

### 14.4 Size-Threshold Cleanup Prompt

- **SYN-64** A successful closed-session sync normally removes the local copy, so retained inactive copies mostly hold unsynchronized work.
- **SYN-65** The **500 MB** threshold (configurable) triggers a prompt, never automatic deletion.
- **SYN-66** The prompt lists retained inactive sessions and offers **Increase Limit**, **Delete Selected Unsynced Sessions** or **Cancel**. Warn clearly that a selected database may hold the only copy of culling decisions.
- **SYN-67** Order by age to help selection. Never delete the oldest unsynced data automatically. Never delete an active session. Cancel never discards current decisions.

### 14.5 Session-Approved RAW Rendering & File Errors

- **SYN-68** When no usable embedded preview can be extracted/decoded, never render sensor RAW silently. Show:

> No usable embedded preview is available. Proceed with RAW image rendering for this session? This may slow navigation and use more memory.

Buttons: **Proceed With RAW Rendering** and **Cancel**.

- **SYN-69** Approval covers the current folder/session and later viewing-fallback needs, without per-image prompts. Do not claim a count of affected images. Do not render the whole folder upfront.
- **SYN-70** Use the same bounded viewer/thumbnail scheduler. In a mixed folder, keep using embedded previews wherever available.
- **SYN-71** Desktop v1 preview-to-JPEG conversion never uses this fallback. A source without a usable embedded JPEG is an unavailable per-file conversion result. The conversion fallback is future scope (Section 15).
- **SYN-72** Another folder needs its own approval.
- **SYN-73** **Cancel:** unsupported images stay identifiable with an unavailable-preview state; other culling continues. Do not reopen the dialog for the same declined session unless the user requests the fallback.
- **SYN-74** RAW rendering is best-effort within the maintained decoder's support. Measure it separately from the preview fast path.
- **SYN-75** **Corrupt/missing EXIF:** keep Unknown fields, report nonfatal errors, continue where a usable preview exists. Never invent capture time from file creation time for matching or stacking.
- **SYN-76** Validate container offsets and decode dimensions before allocating. Unsupported files or exhausted device limits never crash the session or discard its decisions.

## 15. Future Scope & Roadmap
### Mandatory First Fix: Remount Recovery

- **FUT-01** **Priority:** the mandatory first item when future-scope work begins, after the current desktop v1 plan, and before the optional roadmap below. It does not reorder current v1 work or add a v1 gate. Existing folder-identity checks and safe refusals stay. Planned, not implemented.
- **FUT-02** **Problem:** the same external media returns at a different mount point or drive letter. Its photos' `(metadata_hash, relative_path)` keys are unchanged. What is missing is locating and safely associating the existing local database. Do not rewrite photo keys. Do not treat an unfamiliar absolute path as proof of a new folder.

1. **FUT-03** **Path-independent local sessions:** give each saved local session a storage key independent of its absolute path. Keep previous/current mount paths as lookup hints, not identity. This is a local session identifier, not a photo ID and not written to media. Migrate path-keyed local databases recoverably, preserving decisions and WAL-active state through SQLite APIs; never copy or rename a live main database alone.
2. **FUT-04** **Persistent identity evidence first:** prefer provider-supplied persistent volume and directory evidence where its lifetime and platform behaviour are verified. Keep these optional. Volume labels, reused native IDs or a drive letter alone never establish continuity. Cloned media can duplicate identifiers.
3. **FUT-05** **Bounded retained-session catalog:** a small local index of sessions, prior locations and representative photo keys/relative locators. Scan matches nominate candidates without opening every database or waiting for a full scan. The catalog is rebuildable lookup metadata; retained databases stay authoritative. Bound candidate searches, header reads and progress; support cancellation; no full-RAW checksums; no source writes.
4. **FUT-06** **Reverse lookup verification:** for each candidate, resolve several saved relative locators under the newly opened folder and recompute their keys from bounded header reads. A first match nominates a session; more matches strengthen evidence but never prove identity. Support sparse or interrupted databases; never require a record for every photo. Missing/unreadable samples and Unknown metadata are inconclusive; they never permit discarding the old database or inventing a match.
5. **FUT-07** **Explicit uncertain-session recovery:** content-only matches suggest **Resume This Saved Session**; never rebind or merge silently. Show previous/current locations, saved decision counts, and matching/conflicting evidence. Identical backups can match every sampled key, so many matches still do not prove original media. Several candidates need a choice. Zero matches leave recovery unresolved and keep all state. A new independent session needs a safe explicit choice when retained candidates or conflicting state exist. This folder-level choice is distinct from the Section 8.2 photo-level Same Photo/New Occupant choice.
6. **FUT-08** **Owned, recoverable rebinding:** take native folder ownership and separate saved-session ownership before opening/recovering the candidate database. Revalidate evidence before committing the association. Persist binding/catalog changes transactionally or with recoverable journal stages. Prevent two paths/processes from editing one saved session. Never overwrite a database already associated with the new path. Reconciling two retained sessions is a separate Section 9 merge that keeps unresolved alternatives and both states on failure or cancellation.
7. **FUT-09** **Per-photo safety after association:** revalidate each photo before applying its saved decision or allowing edits. A few matching samples never authorize transferring every rating in a folder. Keep missing decisions; block changed-key conflicts (Section 8.2). A mount-path-only rebind never changes portable photo keys, decision timestamps or the portable sync generation; later real portable changes follow Section 9.

- **FUT-10** **Required verification:** changed mount points/drive letters; unchanged relative keys and ratings; reused paths on different media; an existing database at the new path; sparse/single-record/interrupted scans; missing anchors and zero matches; identical backup copies; multiple candidates; concurrent session ownership; cancellation; crash/restart during legacy migration or rebinding; WAL-active state preservation. Verify originals stay unchanged and all unresolved decisions survive. Use synthetic/provider fault tests first, then real removable-media checks on each claimed platform. Missing device evidence keeps the gate open.

### Optional Post-v1 Roadmap

- **FUT-11** **Culling edit history and undo/redo:** record per-photo before/after states for single and bulk tag/rating actions (Section 15.1).
- **FUT-12** **Touch/trackpad ergonomics:** touchscreen-laptop gestures, momentum scrolling, pinch-to-zoom. Reuse framework support. Map gestures to viewer zoom state, which then requests detail; gesture scale is not texture size.
- **FUT-13** **Native mobile frontends:** SwiftUI (iPadOS) and Jetpack Compose (Android) with UniFFI bindings to the core. Security-scoped resources/bookmarks and SAF adapters with real permission/capability handling. The core contracts and restricted-provider tests are required now; the adapters and frontends are later.
- **FUT-14** **Optional synchronized comparison:** side-by-side viewing with linked zoom/pan. Deferred: not needed for the initial workflow, and it adds selection, mixed dimensions/orientation, async loading and memory-budget testing. Reusable viewer transforms should allow it later without a second viewer now.
- **FUT-15** **Broader camera coverage:** extend the verified format/model matrix, including older models, from sample files and maintained decoder/parser support.
- **FUT-16** **Previewless RAW-to-JPEG fallback:** an explicitly approved conversion job may render sensor RAW only for files with no usable embedded preview. Off by default; separate from the embedded-preview path. Disclose that it is slower and may not match the camera look. Preserve originals. Bounded scheduling and camera/dependency validation before enabling. Not a desktop v1 gate.
- **FUT-17** **Capture metadata in converted JPEGs**: copy selected EXIF fields (capture time, camera, exposure) into conversion outputs, with the orientation tag reset and no identifier added. Until then outputs carry no EXIF (Section 16.1).
- **FUT-18** **HDR HEIF tone mapping:** convert HLG/PQ HEIF to SDR for the viewer and conversion, from the published ITU-R BT.2100/BT.2408 formulas. Until then such files are shown unconverted with a warning (Section 5.7).
- **FUT-19** **Coordinated conversion and file jobs:** let rename/move of selected photos run during a preview-to-JPEG conversion of the same folder. Move the selected photos to the front of the conversion queue, convert them first, then hand them to the rename/move job. The conversion continues for the rest and follows any relocated photo through the transfer journal, or reports it. Copy needs no coordination (read-only). Until then, rename/move runs after conversion (Section 16.3).
- **FUT-20** **Rule-based collision manager:** extend Skip / Rename (keep both) / explicit Replace (Section 10.3) with previewed per-batch rules: skip identical files, keep the newer capture or edit, replace only a larger or different file, rename only when sizes differ, apply-to-remaining. TurboCull performs the transfer itself, not an OS dialog. Every rule keeps the prior destination recoverable and never overwrites silently.
- **FUT-21** **Slideshow:** automatic skimming in fullscreen or the detached preview (Section 15.2).
- **FUT-22** **Action after batch jobs:** sleep, hibernate or quit TurboCull when batch jobs finish; no shut down (Section 15.3).
- **FUT-23** **Timezone-aware naming:** record the effective capture timezone in the database and XMP when the user explicitly sets or changes **Convert timezone** from its default. With no default set, use IST (GMT+5:30). Rename/copy/move/export then use the capture-location time, not the camera's default zone. Store per photo in `photos.capture_timezone` (IANA name or fixed offset), merged portably by `updated_at`, written to XMP as `turbocull:capture_timezone` in the private namespace. This is the user's naming intent, distinct from EXIF `OffsetTimeOriginal` (which may be absent or wrong).
- **FUT-24** **Light/dark theme switcher:** detect the system theme (Windows `AppsUseLightTheme` registry; macOS `NSApp.effectiveAppearance`; Linux GTK/Qt settings or `prefers-color-scheme`) and select light or dark by default. The user can override it in settings or from a toolbar button; the choice persists. Use egui's `Visuals::light()` / `dark()`. Applies to the whole application, including detached preview and fullscreen.
- **FUT-25** The optional items are not prerequisites for the initial desktop release. Mandatory remount recovery takes priority when future work begins, not over current v1 work. Out of v1 scope: general photo editing, automatic reject decisions, in-app video generation, photo deletion.

### 15.1 Culling Edit History & Undo/Redo

- **FUT-26** Log the action order, affected photo records, changed field, and each photo's exact before/after value. Capture the target set at execution. Later selection, filter or stack changes never redirect undo/redo to other photos.
- **FUT-27** A bulk operation is one history step. Undo restores each photo's own prior value: ratings `1, 3, 5` set to `4, 4, 4` restore to `1, 3, 5`; flags `on, off, on` set to `on, on, on` restore to `on, off, on`.
- **FUT-28** Redo reapplies the recorded result to the original targets; it never recalculates a toggle. A new edit after undo clears the redo branch. Tag undo/redo never changes ratings; rating undo/redo never changes flags.
- **FUT-29** Record history in the same transaction as the decision. Undo/redo commits a new edit and advances `updated_at` and the sync generation (Section 9). Restoring an old value never restores an old conflict timestamp. If an original target is missing or ambiguous, report it; never apply history to another file.
- **FUT-30** Bound history retention with configurable limits. Keep edit history separate from the transfer/recovery journal. This item does not undo file moves, renames or sidecar deletion.
- **FUT-31** Verify, when implemented: mixed prior ratings/flags, repeated bulk changes, undo then redo, new edits after undo, independence from later selection/filter changes. No history schema or runtime is required for the initial release.

### 15.2 Slideshow (Future Scope)

- **FUT-32** A slideshow skims without a held key, in fullscreen and in the detached preview. It always starts at the currently displayed photo, not where an earlier slideshow stopped.
- **FUT-33** **Pace and direction:** follow UI-77 in both directions. Wait one interval after draw and stop on a preview error. Change the interval live from the fullscreen/detached status strip and with **Skim faster** / **Skim slower**. Play/pause and reverse have configurable shortcuts (unbound until chosen) and status-strip controls.
- **FUT-34** **Culling while it runs:** rating and tag keys work without pausing and apply to the photo displayed when the key is processed. If an edit and an advance fall in the same frame, the edit applies first. Optional (off by default): an edit restarts the interval so the confirmation stays visible. Auto-advance is ignored during a slideshow, so an edit never moves two photos.
- **FUT-35** **Manual navigation stops it:** a previous/next key stops the slideshow, then acts normally (tap moves one; hold skims). It stays stopped until the user starts it again. Esc also stops it, before leaving fullscreen.
- **FUT-36** **Folder boundary:** it stays in the current folder. At the last photo (or first, in reverse) of the active sequence it stops and shows the same end-of-folder choice as manual navigation (Section 4, item 7): open another folder explicitly, or stay. It never opens another folder and never loops.
- **FUT-37** **Pauses:** while a dialog or text field has focus, the window loses focus, or the displayed photo becomes unavailable for editing. It follows the active filter, sort and group presentation. A photo that an edit removes from the filter stays shown until the next advance.
- **FUT-38** **Resources:** a slideshow is navigation at the configured rate, so the preview window keeps prefetching in its direction below the rapid-navigation rate. No inspection decoding while it runs, even when zoomed (Section 5.3). Keep the display awake with the platform's normal power request; release it when the slideshow stops.

### 15.3 Action After Batch Jobs (Future Scope)

- **FUT-39** A long rename, copy, move or JPEG conversion may run unattended. The user chooses what happens when it ends.
- **FUT-40** **Choices:** **Do nothing** (default), **Quit TurboCull**, **Sleep**, **Hibernate**. **Shut down is not offered**: it could end other applications' unsaved work. Offer each choice only where the platform supports and permits it (for example, hibernate only when enabled in the OS). Explain unavailable choices; never hide a failure.
- **FUT-41** **Where:** choose when starting a batch job; change or cancel it any time from the bottom job status area. Not saved as a permanent preference by default. It resets to **Do nothing** after it runs or is cancelled.
- **FUT-42** **Shared job registry across instances:** several instances may run jobs (Section 4). They share one small registry file in OS-local app data beside the folder locks. Read and write it only under an exclusive OS file lock. Replace it atomically (staged file + rename). Bound its size. Each record holds the process ID, process start time and a random instance ID (a process ID alone can be reused after a crash), its running batch jobs and its chosen action.
    1. **FUT-43** Add a job record when a batch job starts; remove it on clean completion. A failed, cancelled or question-waiting job stays as **needs attention** until the user dismisses its report in that instance.
    2. **FUT-44** When an instance's last job ends, it reads the registry. No job records: proceed. Otherwise check each owner's process ID *and* start time. A record whose process is gone, or whose ID now belongs to another program, is stale: remove it, note the crash in the report, and recover its journals when that folder next opens. Live records or any **needs attention** record mean wait or do nothing.
    3. **FUT-45** **Least impact wins:** ignore **Do nothing**. Among the remaining choices of all instances, the least disruptive runs: **Quit TurboCull** < **Sleep** < **Hibernate**. (Sleep + Hibernate gives Sleep; Quit + Sleep gives Quit.) Quit closes the instances that chose an action; Do nothing instances stay open.
    4. **FUT-46** Instances communicate only through the registry. Each polls it about once a second while it has jobs, a chosen action or a running countdown. The instance whose job ends last writes the countdown and winning action. Every instance shows it; **Cancel** in any instance cancels it for all. Before sleep or hibernate, the acting instance writes a sync request; each instance attempts its final database sync (Section 14.2) and records the result. Instances keep running through sleep and hibernate. The acting instance waits for those results, bounded by the final-sync wait, before asking the OS.
- **FUT-47** **Only after a clean finish everywhere:** act only when no live instance has a running or **needs attention** job, every completed job is durable (journals complete, destination databases published, files flushed), and the final syncs were attempted.
- **FUT-48** **Safe execution:** show a countdown (initially **60 s**) with **Cancel** in every instance. Use the OS's normal request, which lets other applications object. Never force other applications to close. If a refused or failed request cannot be shown at the time, report it when TurboCull next opens.
- **FUT-49** **Verification:** first with simulated OS requests (cancel during countdown in another instance, a failed job, a paused job, several jobs ending at different times in two instances, a crashed instance, a reused process ID, conflicting choices resolved by least impact, a refused sleep or hibernate request); then on each claimed platform.

## 16. Background Resized-JPEG Export

### 16.1 Scope & Rendering

- **EXP-01** **Convert Folder to JPEG** defaults to whole-folder conversion in the chosen source directory (default: the folder open for culling). Whole-folder mode ignores the culling filter, rating, tag and selection. See EXP-53 for selection-only conversion. The same configuration is offered after a folder open when the folder has RAW files (Section 14.1). *(1.8.10)*
- **EXP-02** It produces renamed JPEGs for an external keepsake-video workflow while culling continues.
- **EXP-03** Snapshot the input list at job start. Do not recurse into subfolders. Never rediscover generated outputs as inputs.
- **EXP-04** **Pixels:** desktop v1 uses only source JPEG pixels or the usable embedded JPEG preview of a supported RAW/container. Never invoke sensor-RAW development or the Section 14.5 viewing fallback, even when that fallback was approved for the session. Report a missing/corrupt embedded preview for that file and continue per the error policy. The previewless RAW conversion fallback is future scope (Section 15).
- **EXP-05** **Look:** the camera's picture style, tone curve, sharpening and any monochrome/flat look in the preview stay in the output. No automatic brightness correction; no attempt to match darktable. This replaces darktable only for the preview-to-JPEG batch step, not for RAW development or grading. Retained RAW files stay unchanged.

**Source folder**

- **EXP-06** The dialog's **Source folder** defaults to the folder open for culling. It may name another directory without changing the browser's folder, displayed photo or selection (for example, a folder of only JPEGs).
- **EXP-07** Another source is used read-only for the job: take its folder ownership with a non-blocking try-lock (refuse if another instance is culling it); take a transient bounded inventory of its root-level supported files; never create, merge or publish a decision database for it; release ownership when the job ends.
- **EXP-08** Nothing in any source folder is written.
- **EXP-09** Supported inputs: supported RAW containers (their embedded preview), plain JPEG files (their own pixels, with EXIF orientation applied) and HEIF/HEIC/HIF files that are not RAW companions (their own pixels through libheif, Section 5.7).
- **EXP-10** **Whole-folder conversion of a source with RAW files converts only its RAWs**. A JPEG or HEIF with the same stem as a RAW is reported as that RAW's companion. Any other JPEG or HEIF is listed in the job report: "This folder has RAW files, so its JPEG and HEIF files were not converted again; copy them if you need them". Copy or Move transfers them unchanged. See EXP-53 for selection-only conversion. *(1.8.10)*
- **EXP-11** **A source folder without RAW files** (only JPEG and HEIF) is converted only when the user starts **Convert Folder to JPEG** from the toolbar or Tools menu. Its JPEG and HEIF files are decoded, resized and re-encoded as above.
- **EXP-53** **Convert only selected images** MUST default to off and apply only to the folder open for culling. When on, freeze only the grid selection, including selected JPEG and HEIF images even when RAWs are present. A collision choice MUST keep the same inputs. Separate-source conversion and plain file operations remain unchanged. *(1.8.10)*
- **EXP-12** **Output metadata:** outputs carry no capture metadata (EXIF) in desktop v1. Carrying capture metadata into outputs is future scope (Section 15).
- **EXP-13** A JPEG with an embedded ICC profile is converted through it. A JPEG with no profile or colour-space tag is treated as sRGB (the common convention for untagged JPEGs) and marked "assumed sRGB" in the job report. A JPEG with another colour-space tag and no profile is converted as sRGB and listed as "Colour unverified"; one with an Orientation tag outside 1-8 is converted unrotated and listed (Section 5.8).
- **EXP-14** A RAW without a usable preview is reported; rendering it is future scope (Section 15).
- **EXP-15** A RAW of any camera is attempted from its embedded preview (Section 5.8;  replaces the earlier refusal of known non-ILCE-1 models).

**Photos without metadata**

- **EXP-16** When a photo's metadata cannot fill the file name template (for example, no capture time), the output keeps the source file stem.
- **EXP-17** When it cannot fill the leaf template, the output goes to the leaf `unknown-date`.
- **EXP-18** The photo is still converted and resized. A problem is recorded for it (Tools > Problems).
- **EXP-19** Other template errors (invalid syntax, illegal names) still refuse the whole job before any output is written.

### 16.2 Dimensions & Orientation

- **EXP-20** **Default maximum:** **2048 px** on the longest edge, configurable. Keep the aspect ratio; no crop. This is an upper bound, not a required size, fixed height or megapixel target. Example: 6000 x 4000 becomes about 2048 x 1365; portrait dimensions transpose.
- **EXP-21** **Size options:** **Longest edge** (default, 2048 px), **Width**, **Height**, **Percentage of preview size**, **Keep preview size**. Width and height refer to the oriented image. Every option keeps the aspect ratio, never crops and never enlarges; a request larger than the source leaves the source size. The sizing rule below applies with the chosen dimension in place of the longest edge.
- **EXP-22** **Sizing:** from the oriented source-preview dimensions, `scale = min(1, max_edge_px / max(source_width, source_height))`. Apply the same scale to width and height. Round to positive integers without exceeding the maximum or enlarging either dimension.
- **EXP-23** **Small previews:** never upscale; no setting enables it. A preview within the maximum keeps its oriented size (1600 x 1200 stays 1600 x 1200 at 2048). Never invoke RAW development to reach the maximum.
- **EXP-24** **Orientation:** apply orientation, including mirrored cases, to the output pixels. Reset or remove the orientation tag, so video software need not honour EXIF.
- **EXP-25** **Colour:** keep valid profile information consistent with the pixels. No colour-editing or exposure controls. darktable appearance or grading parity is not an acceptance requirement.
- **EXP-35** *(1.7.4)* **Output edge bound:** conversion output MUST have no fixed edge cap below the JPEG format's 65,535 px. Every size option, incl. **Keep preview size**, MAY reach the full oriented preview size; memory bounds stay (PRV-122, PRV-125). The viewer display edge, its limits and its settings overrides MUST stay unchanged; the display still fits the screen.
- **EXP-54** **Full res** MUST default to off. When checked, ignore the size fields, use the largest usable embedded RAW preview or the source JPEG/HEIF pixels, and re-encode at the selected quality without reducing the oriented source dimensions except for JPEG format limits. Keep existing memory safeguards. A blank **Folder name** MUST write directly to the target root with the same collision and source protection rules. *(1.8.13)*

### 16.3 Naming, Destination & Job Control

- **EXP-26** Ask for a target root. Suggest capture date as `yyyy-MM-dd` for the editable leaf-folder template. Configure leaf and output filename separately with the full shared naming editor (Section 10.4), including timezone conversion, live examples, JPEG quality and maximum edge. A missing target root uses the create prompt of Section 10.4.
- **EXP-27** A static leaf gives one output folder. A metadata-dependent leaf may give several sibling folders under the root.
- **EXP-28** Sequence numbers use one frozen deterministic input order across the whole job; they never restart accidentally per generated folder.
- **EXP-29** Rename only output JPEGs, never sources. Exclude every resolved output folder, database/sidecar file and job-owned temporary file from the input snapshot.
- **EXP-30** Preflight all resolved folders and filename collisions together. Default **Ask**: one job-wide prompt **Skip / Overwrite / Rename / Cancel** (Section 10.3); the answer applies to the whole job.
- **EXP-31** **Overwrite** sets the existing file aside, publishes the new output, then removes the old file; on failure the old file is restored. It never overwrites an output of the same job. **Rename** adds `-1`, `-2` ...
- **EXP-32** Stage output safely. Show the bottom progress bar and per-file failures (Section 13.1). In the completion message, display Windows drive-letter output paths without the `\\?\` prefix; retain the original paths for filesystem operations. Support cancellation: remove only incomplete job-owned outputs; keep completed outputs and original media.
- **EXP-33** Keep the last conversion values in memory when another folder opens in the same session, but always ask before starting that folder's job.
- **EXP-34** **Placeholder pane:** the Convert Folder to JPEG form has a side pane that lists every name placeholder with its meaning and an example. A click inserts the placeholder into the **File name** or **Folder name** field.
- **EXP-35** Bound export workers, decoded-buffer reservations and I/O. Export is lower priority than visible culling and yields during rapid navigation. Decode/resize/encode only as much as the output and available preview need. Measure contention with normal viewing; never assume background work is free.

**Other file jobs during conversion**

- **EXP-36** Conversion follows Section 2.1 and never blocks culling.
- **EXP-37** Design: a copy may run beside a conversion of the same folder (both only read), within the shared I/O budget.
- **EXP-38** Rename and move of photos in an active conversion snapshot wait until the conversion finishes or is cancelled, so no conversion reads a file being renamed or moved. A rename or move asked for during a conversion of the open folder is queued with its choices and targets (B3c, 2026-11-24 (h)). The job strip shows "<Renaming|Moving> queued (starts when the JPEG conversion of this folder ends)" with **Cancel**. Other file jobs are refused while it waits. It starts when the conversion ends or is cancelled, after its collision question and any running sync or open identity review. A failed conversion or a folder close drops it with a message; nothing is changed.
- **EXP-39** Copy is not held back.
- **EXP-40** Coordinated reprioritization is future scope (Section 15).

**Concurrent conversions** *(1.8.0)*

- **EXP-48** Several conversions may run at once, each on a different source folder.
- **EXP-49** A conversion of a source that a running conversion reads is refused. A conversion whose destination folder overlaps a running conversion's destination (the same folder, or one inside the other) is refused. The message names the running job.
- **EXP-50** All conversions share one worker pool and one decoded-memory budget (ARC-14). A second job does not double the load. All pause for the navigation gate.
- **EXP-51** A conversion of a folder other than the open one shows a status-only OS window (PLF-02). Closing it does not cancel the job. The job strip lists every job and reopens its window.
- **EXP-52** The application close asks while any conversion runs (XFR-61).

### 16.4 Conversion Performance

- **EXP-41** Conversion is as fast as possible without affecting culling (Section 2.1). Optimize from measurements, in this order (EXP-42 to EXP-47).
- **EXP-42** **Decode only what is needed:** decode at the smallest libjpeg-turbo DCT scale whose output is at least the target size; a 2048 px output never decodes a much larger preview at full resolution. Resize the rest with a SIMD-capable filter of suitable quality. Add a separate, licence-checked resize library only if profiling shows resizing dominates.
- **EXP-43** **Skip work with no effect:** no colour transform when the source is already sRGB; no resize when the decoded size equals the target; no re-encode when a source JPEG already meets every output rule (sRGB, upright, within the size limit, no metadata to remove). Such a file is copied byte-for-byte through the same staged, no-overwrite publication. An orientation-only change at unchanged size may use libjpeg-turbo's lossless transform where the output rules still hold.
- **EXP-44** **Parallel, pipelined workers:** overlap reading the next input with decoding/encoding the current one. Run a bounded number of conversion workers from the Section 2.1 budget. Reuse decoder/encoder instances and buffers per worker. Bound decoded images in flight. Outputs may finish out of order; sequence numbers stay tied to the frozen input order.
- **EXP-45** **Efficient I/O:** read only the preview byte range of a RAW; list each output folder once while planning; flush each output file; flush each output folder once per batch, not per file.
- **EXP-46** **Encoder settings:** expose quality. Default: fast integer DCT, 4:2:0 subsampling. Progressive or optimized-Huffman output is optional and off by default (slower).
- **EXP-47** **Measure before claiming:** record photos/s, CPU, peak memory and the Section 2.1 foreground latency impact on named fixtures and storage. Tune workers and buffers only from those. Publish no throughput figure until measured.

## 17. Profiling & Verification

### 17.1 Performance Measurements

- **VER-01** Profile the first working extraction/decode/viewing path before tuning cache sizes, worker counts and thresholds. The 12 photos/s target and the 40-50 ms scaled-preview estimate stay hypotheses until measured.
- **VER-02** **Record:** hardware/OS; integrated or discrete GPU; storage type/interface; camera model/format; sensor and embedded-preview dimensions; file sizes; software versions; effective settings; cold versus warm cache. Include internal SSDs and representative removable storage, small folders and thousands of files, 2 MP to 100+ MP sources, portrait images, absent/corrupt previews.

**Measure:**

- **VER-03** First-image latency, and time to fill the initial up-to-11-image window without holding back the first image.
- **VER-04** Metadata read, preview extraction, scaled JPEG decode, resize, GPU upload and end-to-end input-to-image, each separately.
- **VER-05** Sustained 12 photos/s navigation (headroom), paced skimming at the configured interval, held arrows, reversals, random jumps and cache misses. Report median, p95/p99 latency and UI frame times, not only throughput.
- **VER-06** Time to fill the current thumbnail view after open, scroll or jump, and until adjacent views are ready.
- **VER-07** Peak process/CPU and GPU memory, in-flight allocations, thumbnail-cache growth, inspection-image replacement/release. Test several independent folder instances without assuming exclusive hardware.
- **VER-08** Analysis off/on, held-arrow suspension/resumption, overlay-toggle response, and simultaneous background JPEG export or transfers. Check that ratings always reach the visible photo and local persistence stays responsive.
- **VER-09** RAW fallback separately, with its memory limits and session approval. Never blend it into preview-only claims.
- **VER-10** Local database commit and sync latency on representative storage, including metadata-only databases with large photo counts. Measure CPU/GPU utilization and battery effects before any efficiency claim.
- **VER-11** Use results to confirm or replace estimates and to set remaining defaults. Publish figures only with their test conditions, after an implementation exists.

### 17.2 Required Behaviour & Recovery Checks

| ID | Area | Checks before release |
| :--- | :--- | :--- |
| **VER-12** | **Folder ownership** | Different folders work concurrently; same folder and aliases are rejected; crashes release ownership; destination locks are respected. |
| **VER-13** | **Navigation/caches** | First-folder 11-entry boundary; middle/end/small-folder cases; no cross-folder cache; stale-job rejection; stable zoom during texture replacement; bounded one-current-photo inspection; thumbnail loading limited to current and adjacent views, eviction only at the cache limit. |
| **VER-14** | **Metadata identity** | Missing original filename/subseconds/serial; identical bodies; identical burst exposures; ambiguous matches; managed and external renames; reused paths never silently transfer decisions. |
| **VER-15** | **Database merge** | Union of disjoint edits; latest per-photo timestamps; equal-time conflicts; stack membership preservation; snapshot generations; complete portable snapshots with WAL-active local state. |
| **VER-16** | **Persistence/recovery** | Interrupted rename/copy/move/conversion stages; source/destination failures; full/read-only/disconnected media; close without sync; Wait/Cancel Closing/Force Stop with active jobs; retained recoverable journals; retained unsynced databases; deletion only after a clean closed session. |
| **VER-17** | **XMP** | Scope switching and confirmation; rating reset to zero; independent rating and Keep restore; missing and unsupported fields; rebuild backup; unknown-property preservation; naming collisions; purge deletion and marker removal reported separately; pre-existing, modified and unowned sidecars protected from deletion. |
| **VER-18** | **UI/workflows** | Combined filters and EXIF sorts; group/single selection; uniform bulk flag/rating changes with the other field unchanged; multi-photo drag/drop; collapse/restore in both previews; pane resize/detach/reattach; editable shortcuts; paced skimming (tap versus hold, start delay, interval, wait for draw, stop on error); step zoom around the pointer (button/key/wheel ratios); per-photo initial view modes; drag and Shift+arrow panning; numeric values only as validated text fields; auto-advance off by default. |
| **VER-19** | **Transfers/naming** | Distinct in-place rename and optional copy/move rename; JPEG and RAW primaries with sidecars; destination DB subset/merge; static and metadata-routed leaves; timezone conversion across date boundaries; case-insensitive collisions; rename cycles; pause/resume/cancel; native/buffered paths with no premature source deletion. |
| **VER-20** | **JPEG export** | Explicit and folder-open-triggered all-folder input snapshots; session-retained configuration; embedded-preview-only RAW handling; configurable maximum edge (initially 2048 px); aspect ratio/no crop; all orientation cases; unchanged size for smaller previews; strict no-upscaling at every maximum; static and per-photo leaf routing; stable output renaming; bottom progress; collision/close/cancellation handling; no mutation of originals. |
| **VER-21** | **Portable contracts** | Restricted mock providers without stable volume IDs, seek, atomic rename or write permission; cancellation and permission loss need no desktop-only assumptions in core. |

- **VER-22** Test new camera support with real samples, including an extracted-preview comparison for the camera picture settings used in the keepsake workflow.
- **VER-23** Test supported editor rating round trips before claiming interoperability.
- **VER-24** Documentation/schema checks never replace these runtime, crash-recovery and device tests.

## Design constraints and defaults

- **PLN-03** **Bounded and honest.** Bound jobs, allocations and queues. A completed edit = a successful local SQLite commit, not an enqueued write. Never report a file operation complete while its database work or source cleanup is pending. Typed errors distinguish unsupported operation, offline/permission loss, collision, recoverable partial completion.
- **PLN-04** **Originals and identity.** Source image contents stay unchanged. No automatic RAW development, XMP write, rating import, photo deletion, or deletion of an unsynchronized local database. A direct-mode open keeps OS-local state and asks on a conflict (design Section 14.0 item 4). Revalidate the full composite matching key at the retained path (Section 8). Path alone, hash alone across paths, and native file tokens are not permanent identity. Read-only source mode forbids folder writes even when the OS allows them.
- **PLN-10** Keep private camera samples out of public repositories and their history.
- **PLN-12** **Evidence-gated values:** worker counts, analysis quiet interval/rate, stacking gap, progress frequency, shutdown timeout, actual cache allocations. Set from profiling or sample evidence; record values and test conditions before release; no silent permanent constants.

### Defaults

Validated, persisted, resettable settings where applicable (Section 13.4).

| ID | Area | Default |
| :--- | :--- | :--- |
| **DEF-01** | Preview window | 10 previous / current / 10 next |
| **DEF-02** | Thumbnails | 120 x 120 tiles, fit inside with padding; cache up to 5,000 within a 1 GB ceiling and safe memory allowance, evict only when full; current view plus one next and one previous view; whole-folder background loading off; three overscan rows |
| **DEF-03** | Skimming | 400 ms start delay, 200 ms interval (5 photos/s; minimum 50 ms, no maximum); always wait for draw |
| **DEF-04** | Rapid navigation | Above 15 photos/s (2026-10-01 profile) |
| **DEF-05** | Inspection dwell | 1 s by default, accepts 0 ms (PRV-41). |
| **DEF-06** | Zoom/pan | Step 25 % of current magnification (buttons full, `+`/`-` half, wheel a quarter per notch) around the pointer; keyboard pan 10 % of view; pin off (PRV-45); initial view **Best fit**. *(1.8.11)* |
| **DEF-07** | Numeric input | Validated text fields with unit and default; no sliders or steppers |
| **DEF-08** | Auto-advance | Off, unbound |
| **DEF-09** | SQLite | `synchronous=FULL`; `NORMAL` only as an explicit weaker-durability option |
| **DEF-10** | Transfer | 64 MB buffered-copy buffer within aggregate limits; **Ask** on collisions |
| **DEF-11** | Sync | Five-minute idle sync; 500 MB inactive-unsynced-session prompt |
| **DEF-12** | JPEG export | 2048 px maximum edge, no upscaling; leaf suggestion `yyyy-MM-dd` capture date; fast integer DCT, 4:2:0, progressive/optimized-Huffman off |
| **DEF-13** | Naming | **Don't repeat parts already in the name** on; **Convert timezone** off; every naming path |
| **DEF-14** | Scheduling | Foreground reservation of at least two logical cores where available (Section 2.1) |

## Risks

Only risks the design already states. No new risk is added here.

| ID | Risk | Accepted or mitigated by |
| :--- | :--- | :--- |
| **RSK-01** | A name key cannot tell a reused file name from the same photo (accepted by the owner). | MAT-06, MAT-08 |
| **RSK-02** | Different photos at one path can share the metadata tuple; neither version token nor key guarantees permanent identity. | MAT-08 |
| **RSK-03** | A file rewritten in place with the same size, write time and creation time is not detected (accepted). | MAT-09, XFR-13 |
| **RSK-04** | Clock skew between devices limits latest-timestamp precedence. | DB-11 |
| **RSK-05** | `synchronous=NORMAL` can lose committed changes on OS/power failure; no setting protects against failed storage hardware. | DB-20, SYN-63 |
| **RSK-06** | Locks coordinate only TurboCull instances of one local user; advisory locks cannot prevent every external race. | LCK-07, XMP-38 |
| **RSK-07** | On FAT and exFAT, renaming a folder to a longer name can change its identity. | LCK-03 |
| **RSK-08** | Above about 2048 px viewer fit, software decode cannot hold 12 photos/s (measured 14 of 60). | PRV-66, PRV-67 |
| **RSK-09** | HDR HEIF is shown without tone mapping; colours are not correct. | PRV-95, FUT-18 |
| **RSK-10** | After a custom file extension, the `<name>.<ext>.xmp` sidecar no longer pairs by name. | NAM-12 |
| **RSK-11** | Read-throttle evidence does not cover cold or removable storage. | ARC-30 |
| **RSK-12** | `xmp:Rating` does not guarantee that every editor reads every sidecar; editor compatibility needs named validation. | XMP-06, VER-23 |
| **RSK-13** | Tracked private camera samples must leave public history before release. | PRN-04, PLN-10 |
| **RSK-14** | Until batch FB is done, large text can wrap, scroll or be cut off. | SET-51 |
| **RSK-15** | External renames without distinguishing evidence are not recovered automatically. | MAT-26 |
| **RSK-16** | Identical backups or cloned media can match every sampled key (future remount recovery). | FUT-04, FUT-07 |
| **RSK-17** | A saved rotate does not update the EXIF thumbnail or pixel-dimension tags. | ROT-10 |
| **RSK-18** | A folder copied by another program while open may copy a database without its WAL. | SYN-21 |
| **RSK-19** | Dropping a cache reference or cancelling a non-interruptible decoder does not free its allocation at once. | ARC-04, PRV-01 |
