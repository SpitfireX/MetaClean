# MetaClean concept

## Purpose

MetaClean is a portable desktop front end for identifying and removing
potentially sensitive metadata from files. It aims to make the workflow
understandable and reviewable without reimplementing format-specific metadata
parsers or cleaners.

## Intended users and workflow

1. Add individual files or a folder using the file picker, or drag and drop
   files/folders into the main window.
2. Review a per-file count of potentially problematic metadata entries.
3. Click a file to open a resizable side panel with the entries MAT2 reports.
   Request a full metadata report when needed, then close the panel or click the
   selected file again to hide it.
4. Remove individual entries from the list or clear the whole list without
   changing the files themselves.
5. Clean one file from its detail view, or clean the whole list.
6. Before either operation, read a clear warning and choose whether to create
   backups of the originals.

## Product principles

- **One window:** list, details, and cleaning controls remain in a single
  application window.
- **Review before action:** show what the cleaner detects before modifying
  files; do not clean automatically on import.
- **Safe by default:** enable backups in the confirmation dialog, make the
  backup before in-place cleaning, verify the result, and report failures.
- **Portable, not falsely universal:** build a native GUI for each desktop OS
  and clearly report which external tools and file formats are available.
- **Use established format support:** delegate sanitization to MAT2 rather than
  creating a parallel metadata-removal implementation.

## Technology choice

The initial implementation uses Rust with **egui/eframe**. It provides a
native desktop executable from one codebase, keeps the interface self-contained
in a single window, and avoids requiring a browser runtime or webview. A
platform-specific build is still required; an eframe executable is not
automatically a statically linked binary and may need system graphics libraries.

MAT2 is the cleaning and problematic-metadata inspection backend. It is invoked
as an installed `mat2` command, not bundled. This keeps the initial application
small and uses MAT2's format handling, but means availability and supported
formats depend on the target platform's MAT2 installation. ExifTool is an
optional `exiftool` command used for the on-demand full-metadata report.

This is a pragmatic first choice rather than a commitment to a single-file
installer. If first-class Windows/macOS support proves difficult with MAT2,
evaluate bundling its Python runtime or replacing the backend with a
cross-platform library before promising uniform format coverage.

## Scope and limitations

The first release targets Linux, Windows, and macOS desktop builds, provided
MAT2 is installed and callable. Android is not in the initial scope: mobile
file access, packaging, MAT2 runtime, and UI interaction need a separate
feasibility spike. MAT2 output determines the problematic-entry count. The
optional complete report is limited to metadata that ExifTool can read.

This tool cannot guarantee that every file is safe to modify or that every
metadata field has been removed. Users should retain backups of important
files and verify cleaned output when it matters.

## First-version acceptance criteria

- A single-window GUI accepts files and folders by picker or drag/drop.
- Each listed file shows inspection state and the count reported by MAT2.
- Clicking an item opens a resizable side panel that shows those entries and
  offers an on-demand full report, with controls to hide it.
- A selected item can be removed from the list, or the whole list can be cleared.
- Per-file and whole-list cleaning both require explicit confirmation.
- Backups are enabled by default and existing backups are never overwritten.
- Cleaning backs up the original before running MAT2 in place and reports
  failures.
- The project has a native build path and documented external-tool requirements.
