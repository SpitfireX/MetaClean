# MetaClean implementation plan

## Milestone 1 — Desktop workflow (current)

- [x] Create a Rust/eframe single-window application and native file dialogs.
- [x] Accept files/folders by dialog and drag/drop; recursively enumerate folders.
- [x] Remove a selected file or clear the list, guarded during background work.
- [x] Inspect each file with MAT2 and show its reported metadata-entry count.
- [x] Provide a per-file detail view and optional full report via ExifTool.
- [x] Add per-file and batch cleaning with a warning and default-on backups.
- [x] Stage cleaning, check output, preserve originals during replacement, and
      report per-file outcomes.
- [x] Document the product concept, technology trade-offs, requirements, and
      current platform limitations.

## Milestone 2 — Reliability and user experience

- Test the supported MAT2 and ExifTool versions and output formats against a
  representative fixture corpus on Linux, Windows, and macOS.
- Add user-visible cancel/progress controls for long batch operations.
- Improve folder traversal feedback and handling of unsupported or unreadable
  files.
- Verify permission, timestamps, extended attributes, and backup behavior on
  each target OS; preserve additional file attributes where feasible.
- Add integration tests for staged cleaning, backup collision handling, failed
  cleaner commands, and replacement rollback.
- Define signed/platform-specific installer packages and dependency discovery.

## Milestone 3 — Portability and release

- Build and exercise release packages on Linux, Windows, and macOS CI runners.
- Decide whether to bundle MAT2, its runtime dependencies, and ExifTool, or
  require system installations per platform. Document licenses and update flow
  before bundling any third-party components.
- Measure binary/package size and startup time for release configurations.
- Add release notes, checksums/signing, and a tested upgrade process.

## Future Android investigation

- Prototype egui on Android and validate file-provider/storage access.
- Determine whether MAT2 can be packaged and maintained on-device without an
  unsuitable runtime or permission model.
- Revisit touch layout, import/export flow, and backup destinations before
  adding Android to the supported-platform list.

## Release gate

Do not call a platform supported based only on successful compilation. Confirm
file selection, drag/drop or platform-appropriate import, metadata inspection,
backup creation, clean replacement, and error recovery on that platform.
