# MetaClean

MetaClean is a small desktop interface for reviewing metadata reported by
[MAT2](https://0xacab.org/jvoisin/mat2) and cleaning selected files. The first
version is written in Rust with egui and runs as one native desktop window.

## Requirements

- Rust and Cargo to build from source.
- MAT2 installed and available as `mat2` on `PATH` for metadata inspection and
  cleaning.
- ExifTool available as `exiftool` on `PATH` for the optional full-metadata view.

The app does not bundle these command-line tools. MAT2 and ExifTool availability
and packaging differ across operating systems.

## Run

```sh
cargo run
```

Add files with **Add files…**, choose a folder with **Add folder…**, or drop
files and folders into the window. Click a file to open its resizable details
side panel; click **Close** or click the selected file again to hide it. The
panel shows metadata reported by MAT2 and offers **Inspect all metadata…** for
an ExifTool report. Before any cleaning operation, MetaClean warns that file
contents will change and lets you choose whether to save a backup.

Use **Remove from list** beside an entry to remove just that file, or
**Clear list** in the toolbar to remove all entries. These controls are
temporarily unavailable while metadata work or cleaning is in progress.

Cleaning runs MAT2 directly on the original file. When backups are enabled, the
original is first copied to a neighboring `*.metaclean-backup` file. Without a
backup, MetaClean cannot restore the original if in-place cleaning fails.

## Current platform status

The GUI is designed for native Linux, Windows, and macOS builds. This is not a
statically linked, dependency-free executable: platform graphics libraries and
the external metadata tools must be installed or packaged separately. Android
is a future possibility, but the desktop file dialogs, filesystem workflow,
MAT2 runtime, and packaging have not been adapted or tested for it.

## Validate

```sh
cargo test
cargo check
```
