# TurboCull contributor instructions

<!-- TOC:BEGIN -->
<details>
<summary>Table of Contents</summary>

- [Code and safety](#code-and-safety)
- [Checks](#checks)

</details>
<!-- TOC:END -->

## Code and safety

- Keep photo, database, and job policy in `turbocull_core`. Keep desktop UI and platform adapters in `turbocull_egui`.
- Follow the [design specification](docs/design-doc.md). Do not add a path that deletes source photos.
- Keep queues and allocations bounded. Commit decisions before reporting success. Journal file jobs before mutation.
- Bump the settings schema version whenever a field, default, or meaning changes.
- Do not add private photos, databases, logs, credentials, or unlicensed fixtures. Use synthetic data for automated tests.
- Review dependency licences and provenance before adding or redistributing code or binaries.

## Checks

- Run the smallest relevant test after a change. See [developer setup](docs/contribute.md#for-developers).
- Do not enable the `fault-injection` or `profiling` features in release builds.
- Before a release, run the [build and packaging checks](docs/release.md). Do not infer platform or camera support from a headless pass.
- Generate the table of contents with `python scripts/doc_toc.py` when adding a document or changing headings.
