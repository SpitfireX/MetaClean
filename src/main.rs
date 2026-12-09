use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use eframe::egui;
use serde_json::Value;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 680.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };

    eframe::run_native(
        "MetaClean",
        options,
        Box::new(|_creation_context| Ok(Box::new(MetaCleanApp::default()))),
    )
}

#[derive(Clone, Debug)]
struct MetadataEntry {
    key: String,
    value: String,
}

#[derive(Default)]
struct FileEntry {
    path: PathBuf,
    problematic: Vec<MetadataEntry>,
    all_metadata: Option<Vec<MetadataEntry>>,
    cleanable: bool,
    status: String,
}

enum CleanTarget {
    One(usize),
    All,
}

enum WorkerMessage {
    InspectionFinished {
        index: usize,
        result: Result<Vec<MetadataEntry>, String>,
    },
    FullInspectionFinished {
        index: usize,
        result: Result<Vec<MetadataEntry>, String>,
    },
    CleanFinished {
        index: usize,
        result: Result<CleanOutcome, String>,
    },
    BatchCleanFinished,
}

struct CleanOutcome {
    remaining: Result<Vec<MetadataEntry>, String>,
    backup_path: Option<PathBuf>,
    cleanup_warning: Option<String>,
}

struct MetaCleanApp {
    files: Vec<FileEntry>,
    selected: Option<usize>,
    sender: Sender<WorkerMessage>,
    receiver: Receiver<WorkerMessage>,
    pending_confirmation: Option<CleanTarget>,
    create_backup: bool,
    cleaning: bool,
    notice: Option<String>,
}

impl Default for MetaCleanApp {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            files: Vec::new(),
            selected: None,
            sender,
            receiver,
            pending_confirmation: None,
            create_backup: true,
            cleaning: false,
            notice: None,
        }
    }
}

impl MetaCleanApp {
    fn can_edit_list(&self) -> bool {
        !self.cleaning
            && self.pending_confirmation.is_none()
            && self.files.iter().all(|entry| {
                entry.status != "Checking metadata…" && entry.status != "Loading full metadata…"
            })
    }

    fn remove_file(&mut self, index: usize) {
        if !self.can_edit_list() || index >= self.files.len() {
            return;
        }
        self.files.remove(index);
        self.selected = selected_after_removal(self.selected, index, self.files.len());
    }

    fn clear_list(&mut self) {
        if !self.can_edit_list() {
            return;
        }
        self.files.clear();
        self.selected = None;
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let mut discovered = Vec::new();
        let mut visited = HashSet::new();

        for path in paths {
            if path.is_dir() {
                if let Err(error) = collect_files(&path, &mut discovered) {
                    self.notice =
                        Some(format!("Could not read folder {}: {error}", path.display()));
                }
            } else if path.is_file() {
                discovered.push(path);
            }
        }

        let mut jobs = Vec::new();
        for path in discovered {
            let path = match fs::canonicalize(&path) {
                Ok(path) => path,
                Err(error) => {
                    self.notice = Some(format!("Could not open a selected path: {error}"));
                    continue;
                }
            };
            if !visited.insert(path.clone()) || self.files.iter().any(|entry| entry.path == path) {
                continue;
            }

            let index = self.files.len();
            self.files.push(FileEntry {
                path: path.clone(),
                status: "Checking metadata…".to_owned(),
                ..Default::default()
            });
            jobs.push((index, path));
        }

        if !jobs.is_empty() {
            let sender = self.sender.clone();
            thread::spawn(move || {
                for (index, path) in jobs {
                    let result = inspect_problematic(&path);
                    let _ = sender.send(WorkerMessage::InspectionFinished { index, result });
                }
            });
        }
    }

    fn inspect_all_metadata(&mut self, index: usize) {
        let Some(entry) = self.files.get_mut(index) else {
            return;
        };
        let path = entry.path.clone();
        entry.status = "Loading full metadata…".to_owned();
        entry.all_metadata = None;
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = inspect_all(&path);
            let _ = sender.send(WorkerMessage::FullInspectionFinished { index, result });
        });
    }

    fn request_clean(&mut self, target: CleanTarget) {
        self.create_backup = true;
        self.pending_confirmation = Some(target);
    }

    fn start_clean(&mut self, target: CleanTarget) {
        let indices: Vec<usize> = match target {
            CleanTarget::One(index) => vec![index],
            CleanTarget::All => (0..self.files.len()).collect(),
        };
        let jobs: Vec<_> = indices
            .into_iter()
            .filter_map(|index| {
                self.files.get_mut(index).map(|entry| {
                    entry.status = "Cleaning…".to_owned();
                    (index, entry.path.clone())
                })
            })
            .collect();

        if jobs.is_empty() {
            return;
        }
        self.cleaning = true;
        let backup = self.create_backup;
        let sender = self.sender.clone();
        thread::spawn(move || {
            for (index, path) in jobs {
                let result = clean_file(&path, backup);
                let _ = sender.send(WorkerMessage::CleanFinished { index, result });
            }
            let _ = sender.send(WorkerMessage::BatchCleanFinished);
        });
    }

    fn receive_worker_messages(&mut self) {
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                WorkerMessage::InspectionFinished { index, result } => {
                    if let Some(entry) = self.files.get_mut(index) {
                        match result {
                            Ok(metadata) => {
                                entry.problematic = metadata;
                                entry.cleanable = true;
                                entry.status = "Ready".to_owned();
                            }
                            Err(error) => {
                                entry.cleanable = false;
                                entry.status = format!("Inspection failed: {error}");
                            }
                        }
                    }
                }
                WorkerMessage::FullInspectionFinished { index, result } => {
                    if let Some(entry) = self.files.get_mut(index) {
                        match result {
                            Ok(metadata) => {
                                entry.all_metadata = Some(metadata);
                                entry.status = "Ready".to_owned();
                            }
                            Err(error) => {
                                entry.status = format!("Full inspection failed: {error}");
                            }
                        }
                    }
                }
                WorkerMessage::CleanFinished { index, result } => {
                    if let Some(entry) = self.files.get_mut(index) {
                        match result {
                            Ok(outcome) => {
                                entry.cleanable = true;
                                match outcome.remaining {
                                    Ok(metadata) => {
                                        entry.problematic = metadata;
                                        entry.status = "Cleaned".to_owned();
                                    }
                                    Err(error) => {
                                        entry.status =
                                            format!("Cleaned, but verification failed: {error}");
                                    }
                                }
                                entry.all_metadata = None;
                                if let Some(backup) = outcome.backup_path {
                                    entry.status =
                                        format!("{} · backup: {}", entry.status, backup.display());
                                }
                                if let Some(warning) = outcome.cleanup_warning {
                                    entry.status = format!("{} · {warning}", entry.status);
                                }
                            }
                            Err(error) => {
                                entry.status = format!("Cleaning failed: {error}");
                            }
                        }
                    }
                }
                WorkerMessage::BatchCleanFinished => self.cleaning = false,
            }
        }
    }
}

fn selected_after_removal(
    selected: Option<usize>,
    removed_index: usize,
    remaining_len: usize,
) -> Option<usize> {
    match selected {
        Some(index) if index == removed_index => {
            (remaining_len > 0).then_some(removed_index.min(remaining_len.saturating_sub(1)))
        }
        Some(index) if index > removed_index => Some(index - 1),
        selection => selection,
    }
}

impl eframe::App for MetaCleanApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_worker_messages();

        egui::TopBottomPanel::top("toolbar").show(context, |ui| {
            ui.horizontal(|ui| {
                ui.heading("MetaClean");
                ui.separator();
                if ui.button("Add files…").clicked() {
                    if let Some(paths) = rfd::FileDialog::new().pick_files() {
                        self.add_paths(paths);
                    }
                }
                if ui.button("Add folder…").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        self.add_paths(vec![path]);
                    }
                }
                ui.separator();
                let clear_list = ui.add_enabled(
                    self.can_edit_list() && !self.files.is_empty(),
                    egui::Button::new("Clear list"),
                );
                if clear_list.clicked() {
                    self.clear_list();
                }
                let clean_all = ui.add_enabled(
                    !self.cleaning
                        && !self.files.is_empty()
                        && self.files.iter().all(|entry| {
                            entry.status != "Checking metadata…"
                                && entry.status != "Loading full metadata…"
                        }),
                    egui::Button::new("Clean all"),
                );
                if clean_all.clicked() {
                    self.request_clean(CleanTarget::All);
                }
            });
        });

        egui::CentralPanel::default().show(context, |ui| {
            if let Some(notice) = self.notice.take() {
                ui.label(egui::RichText::new(notice).color(egui::Color32::DARK_RED));
            }

            let dropped_files = context.input(|input| input.raw.dropped_files.clone());
            let dropped_paths: Vec<_> = dropped_files
                .into_iter()
                .filter_map(|file| file.path)
                .collect();
            if !dropped_paths.is_empty() {
                self.add_paths(dropped_paths);
            }

            ui.horizontal(|ui| {
                ui.set_min_height(ui.available_height());
                ui.allocate_ui_with_layout(
                    egui::vec2(330.0, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.heading(format!("Files ({})", self.files.len()));
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .id_salt("file-list")
                            .show(ui, |ui| {
                                for (index, entry) in self.files.iter().enumerate() {
                                    let name = entry
                                        .path
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy();
                                    let label = format!(
                                        "{}\n{} problematic entr{} · {}",
                                        name,
                                        entry.problematic.len(),
                                        if entry.problematic.len() == 1 {
                                            "y"
                                        } else {
                                            "ies"
                                        },
                                        entry.status
                                    );
                                    if ui
                                        .selectable_label(self.selected == Some(index), label)
                                        .clicked()
                                    {
                                        self.selected = Some(index);
                                    }
                                }
                            });
                    },
                );
                ui.separator();
                ui.vertical(|ui| self.show_details(ui));
            });
        });

        if self.pending_confirmation.is_some() {
            egui::Modal::new(egui::Id::new("clean-confirmation")).show(context, |ui| {
                ui.heading("Clean file metadata?");
                ui.label(
                    "Cleaning changes file contents. Although MetaClean uses a staged copy, \
                     unexpected errors or unsupported file formats can still cause data loss.",
                );
                ui.add_space(8.0);
                ui.checkbox(
                    &mut self.create_backup,
                    "Create a backup of each original file",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.pending_confirmation = None;
                    }
                    if ui.button("Continue").clicked() {
                        if let Some(target) = self.pending_confirmation.take() {
                            self.start_clean(target);
                        }
                    }
                });
            });
        }

        context.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

impl MetaCleanApp {
    fn show_details(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.selected else {
            ui.heading("File details");
            ui.label("Add files, or drop them anywhere in this window.");
            ui.label("Select a file to inspect its metadata.");
            return;
        };
        let Some(entry) = self.files.get(index) else {
            return;
        };
        let path = entry.path.clone();
        let problematic = entry.problematic.clone();
        let all_metadata = entry.all_metadata.clone();
        let cleanable = entry.cleanable;
        let status = entry.status.clone();

        let mut removed = false;
        ui.horizontal(|ui| {
            ui.heading(path.file_name().unwrap_or_default().to_string_lossy());
            let remove_file =
                ui.add_enabled(self.can_edit_list(), egui::Button::new("Remove from list"));
            if remove_file.clicked() {
                self.remove_file(index);
                removed = true;
            }
        });
        if removed {
            return;
        }
        ui.label(path.display().to_string());
        ui.label(&status);
        ui.separator();

        ui.horizontal(|ui| {
            ui.heading(format!("Problematic metadata ({})", problematic.len()));
            let can_clean = !self.cleaning && cleanable && status != "Loading full metadata…";
            if ui
                .add_enabled(can_clean, egui::Button::new("Clean this file"))
                .clicked()
            {
                self.request_clean(CleanTarget::One(index));
            }
            let inspect_button = ui.add_enabled(
                !self.cleaning && all_metadata.is_none() && status != "Loading full metadata…",
                egui::Button::new("Inspect all metadata…"),
            );
            if inspect_button.clicked() {
                self.inspect_all_metadata(index);
            }
        });

        egui::ScrollArea::vertical()
            .id_salt(("details", index))
            .show(ui, |ui| {
                for metadata in &problematic {
                    ui.group(|ui| {
                        ui.strong(&metadata.key);
                        ui.label(&metadata.value);
                    });
                }
                if let Some(metadata) = all_metadata {
                    ui.add_space(12.0);
                    ui.heading("All metadata (ExifTool)");
                    if metadata.is_empty() {
                        ui.label("No metadata reported by ExifTool.");
                    }
                    for item in metadata {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(format!("{}:", item.key));
                            ui.label(item.value);
                        });
                    }
                }
            });
    }
}

fn collect_files(folder: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(folder)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_files(&entry.path(), files)?;
        } else if file_type.is_file() {
            files.push(entry.path());
        }
    }
    Ok(())
}

fn inspect_problematic(path: &Path) -> Result<Vec<MetadataEntry>, String> {
    let output = Command::new("mat2")
        .arg("--show")
        .arg(path)
        .output()
        .map_err(|error| format!("Could not run MAT2: {error}. Install MAT2 and try again."))?;

    if !output.status.success() {
        return Err(command_error(&output));
    }

    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(parse_mat2_metadata(&text))
}

fn parse_mat2_metadata(output: &str) -> Vec<MetadataEntry> {
    output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("[+") || trimmed.starts_with("[-") {
                return None;
            }
            let (key, value) = trimmed.split_once(':')?;
            if key.trim().is_empty() {
                return None;
            }
            Some(MetadataEntry {
                key: key.trim().to_owned(),
                value: value.trim().to_owned(),
            })
        })
        .collect()
}

fn inspect_all(path: &Path) -> Result<Vec<MetadataEntry>, String> {
    let output = Command::new("exiftool")
        .args(["-json", "-G1", "-a", "-s"])
        .arg(path)
        .output()
        .map_err(|error| {
            format!("Could not run ExifTool: {error}. Install ExifTool to inspect all metadata.")
        })?;

    if !output.status.success() {
        return Err(command_error(&output));
    }

    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("ExifTool returned invalid JSON: {error}"))?;
    let records = value
        .as_array()
        .ok_or_else(|| "ExifTool returned an unexpected metadata format.".to_owned())?;
    let mut metadata = Vec::new();
    for record in records {
        let Some(fields) = record.as_object() else {
            continue;
        };
        for (key, value) in fields {
            if key != "SourceFile" {
                metadata.push(MetadataEntry {
                    key: key.clone(),
                    value: match value {
                        Value::String(text) => text.clone(),
                        _ => value.to_string(),
                    },
                });
            }
        }
    }
    metadata.sort_by(|left, right| left.key.cmp(&right.key));
    Ok(metadata)
}

fn command_error(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if stderr.is_empty() {
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if stdout.is_empty() {
            format!("process exited with {}", output.status)
        } else {
            stdout
        }
    } else {
        stderr
    }
}

fn clean_file(path: &Path, keep_backup: bool) -> Result<CleanOutcome, String> {
    let file_type = fs::symlink_metadata(path)
        .map_err(|error| format!("Could not access {}: {error}", path.display()))?
        .file_type();
    if file_type.is_symlink() || !file_type.is_file() {
        return Err("Only regular files can be cleaned.".to_owned());
    }

    let file_name = path
        .file_name()
        .ok_or_else(|| "The selected path has no file name.".to_owned())?;
    let staging =
        tempfile::tempdir().map_err(|error| format!("Could not create staging area: {error}"))?;
    let staged_input = staging.path().join(file_name);
    fs::copy(path, &staged_input)
        .map_err(|error| format!("Could not stage original file: {error}"))?;

    let output = Command::new("mat2")
        .arg(&staged_input)
        .output()
        .map_err(|error| format!("Could not run MAT2: {error}. Install MAT2 and try again."))?;
    if !output.status.success() {
        return Err(command_error(&output));
    }

    let staged_cleaned = mat2_output_path(&staged_input)?;
    if !staged_cleaned.is_file() {
        return Err("MAT2 completed but did not create its expected cleaned output.".to_owned());
    }

    let original_permissions = fs::metadata(path)
        .map_err(|error| format!("Could not read original file permissions: {error}"))?
        .permissions();
    let replacement = unique_sibling_path(path, ".metaclean-replacement")?;
    copy_new_file(&staged_cleaned, &replacement)
        .map_err(|error| format!("Could not prepare cleaned replacement: {error}"))?;
    if let Err(error) = fs::set_permissions(&replacement, original_permissions) {
        let _ = fs::remove_file(&replacement);
        return Err(format!(
            "Could not preserve original file permissions: {error}"
        ));
    }

    let backup_path = if keep_backup {
        match create_backup(path) {
            Ok(path) => Some(path),
            Err(error) => {
                let _ = fs::remove_file(&replacement);
                return Err(format!("Could not create original-file backup: {error}"));
            }
        }
    } else {
        None
    };

    let rollback = unique_sibling_path(path, ".metaclean-rollback")?;
    if let Err(error) = fs::rename(path, &rollback) {
        let _ = fs::remove_file(&replacement);
        return Err(format!(
            "Could not preserve original before replacement: {error}"
        ));
    }
    if let Err(error) = fs::rename(&replacement, path) {
        let restore = fs::rename(&rollback, path);
        let _ = fs::remove_file(&replacement);
        return match restore {
            Ok(()) => Err(format!("Could not replace original file: {error}")),
            Err(restore_error) => Err(format!(
                "Could not replace original file ({error}) or restore it ({restore_error}); \
                 original remains at {}",
                rollback.display()
            )),
        };
    }

    let cleanup_warning = fs::remove_file(&rollback).err().map(|error| {
        format!(
            "could not remove temporary original {}: {error}",
            rollback.display()
        )
    });
    let remaining = inspect_problematic(path);
    Ok(CleanOutcome {
        remaining,
        backup_path,
        cleanup_warning,
    })
}

fn mat2_output_path(input: &Path) -> Result<PathBuf, String> {
    let file_name = input
        .file_name()
        .ok_or_else(|| "The staged file has no file name.".to_owned())?;
    let stem = input
        .file_stem()
        .ok_or_else(|| "The staged file has no file name.".to_owned())?;
    let mut output_name = OsString::from(stem);
    output_name.push(".cleaned");
    if let Some(extension) = input.extension() {
        output_name.push(".");
        output_name.push(extension);
    }
    let output_path = input.with_file_name(output_name);
    if output_path.file_name() == Some(file_name) {
        return Err("Could not derive the cleaned output file name.".to_owned());
    }
    Ok(output_path)
}

fn unique_sibling_path(original: &Path, suffix: &str) -> Result<PathBuf, String> {
    let file_name = original
        .file_name()
        .ok_or_else(|| "The original path has no file name.".to_owned())?
        .to_string_lossy();
    let parent = original.parent().unwrap_or_else(|| Path::new("."));
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("System clock error: {error}"))?
        .as_millis();

    for counter in 0..1000 {
        let candidate = parent.join(format!("{file_name}{suffix}-{timestamp}-{counter}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err("Could not find an unused temporary file name.".to_owned())
}

fn copy_new_file(source: &Path, destination: &Path) -> io::Result<()> {
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    if let Err(error) = io::copy(&mut input, &mut output) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    output.flush()
}

fn create_backup(original: &Path) -> io::Result<PathBuf> {
    let file_name = original
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing file name"))?
        .to_string_lossy();
    let parent = original.parent().unwrap_or_else(|| Path::new("."));
    for counter in 0..1000 {
        let suffix = if counter == 0 {
            ".metaclean-backup".to_owned()
        } else {
            format!(".metaclean-backup.{counter}")
        };
        let candidate = parent.join(format!("{file_name}{suffix}"));
        match copy_new_file(original, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not find an unused backup file name",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mat2_metadata_lines_without_headers() {
        let output = "[+] Metadata for file.png:\n    Comment: private note\n    Artist: Example\n";
        let entries = parse_mat2_metadata(output);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].key, "Comment");
        assert_eq!(entries[0].value, "private note");
    }

    #[test]
    fn derives_mat2_cleaned_output_name() {
        let output = mat2_output_path(Path::new("/tmp/photo.png")).unwrap();
        assert_eq!(output, PathBuf::from("/tmp/photo.cleaned.png"));
    }

    #[test]
    fn derives_output_name_for_extensionless_files() {
        let output = mat2_output_path(Path::new("/tmp/README")).unwrap();
        assert_eq!(output, PathBuf::from("/tmp/README.cleaned"));
    }

    #[test]
    fn backups_preserve_contents_without_overwriting_existing_backups() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("photo.jpg");
        fs::write(&original, b"original").unwrap();

        let first = create_backup(&original).unwrap();
        let second = create_backup(&original).unwrap();

        assert_ne!(first, second);
        assert_eq!(fs::read(first).unwrap(), b"original");
        assert_eq!(fs::read(second).unwrap(), b"original");
    }

    #[test]
    fn selection_tracks_file_removals() {
        assert_eq!(selected_after_removal(Some(2), 1, 3), Some(1));
        assert_eq!(selected_after_removal(Some(1), 1, 3), Some(1));
        assert_eq!(selected_after_removal(Some(2), 2, 2), Some(1));
        assert_eq!(selected_after_removal(Some(0), 2, 2), Some(0));
        assert_eq!(selected_after_removal(Some(0), 0, 0), None);
    }
}
