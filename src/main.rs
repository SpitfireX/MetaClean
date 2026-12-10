use std::{
    collections::HashSet,
    fs,
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

use eframe::egui::{self, TextBuffer};
use serde_json::Value;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 680.0])
            .with_min_inner_size([720.0, 480.0])
            .with_drag_and_drop(true),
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
    mat2_metadata: Option<Vec<MetadataEntry>>,
    exiftool_metadata: Option<Vec<MetadataEntry>>,
    cleanable: Option<bool>,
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
}

struct CleanOutcome {
    remaining: Result<Vec<MetadataEntry>, String>,
    backup_path: Option<PathBuf>,
}

struct MetaCleanApp {
    files: Vec<FileEntry>,
    selected: Option<usize>,
    sender: Sender<WorkerMessage>,
    receiver: Receiver<WorkerMessage>,
    pending_confirmation: Option<CleanTarget>,
    create_backup: bool,
    busy: bool,
    notice: Option<String>,
    running_jobs: usize,
    confirm_exit: bool,
    force_exit: bool,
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
            busy: false,
            notice: None,
            running_jobs: 0,
            confirm_exit: false,
            force_exit: false,
        }
    }
}

impl MetaCleanApp {
    fn can_edit_list(&self) -> bool {
        !self.busy
            && self.pending_confirmation.is_none()
    }

    fn remove_file(&mut self, index: usize) {
        if !self.can_edit_list() || index >= self.files.len() {
            return;
        }
        self.files.remove(index);
        self.selected = selected_after_removal(self.selected, index);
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

        self.busy = true;
        self.running_jobs = jobs.len();

        for (index, path) in jobs {
            let sender = self.sender.clone();

            thread::spawn(move || {
                let result = inspect_problematic(&path);
                let _ = sender.send(WorkerMessage::InspectionFinished { index, result });
            });
        }
    }

    fn inspect_all_metadata(&mut self, index: usize) {
        let Some(entry) = self.files.get_mut(index) else {
            return;
        };
        let path = entry.path.clone();
        entry.exiftool_metadata = None;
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
            CleanTarget::All => self.files.iter().enumerate().filter_map(|(i, e)| {
                if e.cleanable.map_or(false, |c| c) &&
                    e.mat2_metadata.as_ref()
                        .map_or(0, |m| m.len()) > 0 {
                    Some(i)
                } else {
                    None
                }
            }).collect(),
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
        self.busy = true;
        let backup = self.create_backup;

        self.running_jobs = jobs.len();

        for (index, path) in jobs {
            let sender = self.sender.clone();

            thread::spawn(move || {
                let result = clean_file(&path, backup);
                let _ = sender.send(WorkerMessage::CleanFinished { index, result });
            });
        }
    }

    fn receive_worker_messages(&mut self) {
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                WorkerMessage::InspectionFinished { index, result } => {
                    if let Some(entry) = self.files.get_mut(index) {
                        match result {
                            Ok(metadata) => {
                                entry.mat2_metadata = Some(metadata);
                                entry.cleanable = Some(true);
                                entry.status = "Ready".to_owned();
                            }
                            Err(error) => {
                                entry.cleanable = Some(false);
                                entry.status = format!("Inspection failed: {error}");
                            }
                        }
                    }

                    self.running_jobs = self.running_jobs.saturating_sub(1);
                    if self.running_jobs == 0 {
                        self.busy = false;
                    }
                }
                WorkerMessage::FullInspectionFinished { index, result } => {
                    if let Some(entry) = self.files.get_mut(index) {
                        match result {
                            Ok(metadata) => {
                                entry.exiftool_metadata = Some(metadata);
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
                                entry.cleanable = Some(true);
                                match outcome.remaining {
                                    Ok(metadata) => {
                                        entry.mat2_metadata = Some(metadata);
                                        entry.status = "Cleaned".to_owned();
                                    }
                                    Err(error) => {
                                        entry.status =
                                            format!("Cleaned, but verification failed: {error}");
                                    }
                                }
                                entry.exiftool_metadata = None;
                                if let Some(backup) = outcome.backup_path {
                                    entry.status =
                                        format!("{} · backup: {}", entry.status, backup.display());
                                }
                            }
                            Err(error) => {
                                entry.status = format!("Cleaning failed: {error}");
                            }
                        }
                    }

                    self.running_jobs = self.running_jobs.saturating_sub(1);
                    if self.running_jobs == 0 {
                        self.busy = false;
                    }
                }
            }
        }
    }
}

fn selected_after_removal(selected: Option<usize>, removed_index: usize) -> Option<usize> {
    match selected {
        Some(index) if index == removed_index => None,
        Some(index) if index > removed_index => Some(index - 1),
        selection => selection,
    }
}

impl eframe::App for MetaCleanApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_worker_messages();

        egui::TopBottomPanel::top("toolbar").show(context, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(48.0);

                ui.heading("MetaClean");

                ui.separator();

                let add_files = ui.add_enabled(
                    self.can_edit_list(),
                    egui::Button::new("Add files…"),
                );
                if add_files.clicked() {
                    if let Some(paths) = rfd::FileDialog::new().pick_files() {
                        self.add_paths(paths);
                    }
                }

                let add_folder = ui.add_enabled(
                    self.can_edit_list(),
                    egui::Button::new("Add folder…"),
                );
                if add_folder.clicked() {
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
                    self.can_edit_list() && !self.files.is_empty(),
                    egui::Button::new("Clean all"),
                );
                if clean_all.clicked() {
                    self.request_clean(CleanTarget::All);
                }

                ui.separator();

                if !self.can_edit_list() {
                    ui.spinner();
                    ui.label(format!("{} job{} running…",
                        self.running_jobs,
                        if self.running_jobs != 1 {""} else {"s"})
                    );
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

            ui.heading(format!("Files ({})", self.files.len()));
            ui.separator();
            if self.files.is_empty() {
                ui.label("Add files, or drop them anywhere in this window.");
            }
            let can_edit_list = self.can_edit_list();
            let mut remove_index = None;
            egui::ScrollArea::vertical()
                .id_salt("file-list")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.vertical_centered_justified(|ui|{
                        for (index, entry) in self.files.iter().enumerate() {
                            let name = entry.path.file_name().unwrap_or_default().to_string_lossy();

                            let message = match &entry.mat2_metadata {
                                Some(m) => format!(
                                    "{} problematic entr{} · {}",
                                    m.len(),
                                    if m.len() == 1 {
                                        "y"
                                    } else {
                                        "ies"
                                    },
                                    entry.status
                                ),
                                None => entry.status.clone()
                            };

                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            ui.horizontal(|ui| {
                                egui::Sides::new().show(
                                    ui,
                                    |ui| {
                                        ui.horizontal(|ui| {

                                            Self::show_status(ui, entry, true);

                                            if ui
                                                .selectable_label(self.selected == Some(index), format!("{name}\n{message}"))
                                                .clicked()
                                            {
                                                self.selected = (self.selected != Some(index)).then_some(index);
                                            }
                                        })
                                    },
                                    |ui| {
                                        if ui
                                            .add_enabled(can_edit_list, egui::Button::new("x"))
                                            .clicked()
                                        {
                                            remove_index = Some(index);
                                        }
                                    });
                            });
                        }
                    });
                });
            if let Some(index) = remove_index {
                self.remove_file(index);
            }
        });

        if self.selected.is_some() {
            let vw = context.screen_rect().width();
            egui::SidePanel::right("file-details")
                .resizable(true)
                .default_width(vw / 2.0)
                .min_width(200.0)
                .max_width(vw - 300.0)
                .show(context, |ui| self.show_details(ui));
        }

        if self.pending_confirmation.is_some() {
            egui::Modal::new(egui::Id::new("clean-confirmation")).show(context, |ui| {
                ui.heading("Clean file metadata?");
                ui.label(
                    "Cleaning modifies the original file in place. Unsupported formats or \
                     unexpected errors can cause data loss. Create a backup to preserve \
                     the original before continuing.",
                );
                ui.add_space(8.0);
                ui.checkbox(
                    &mut self.create_backup,
                    "Create a backup of original file(s)",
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

        if context.input(|i| i.viewport().close_requested()) {
            if self.busy && !self.force_exit {
                context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm_exit = true;
                self.force_exit = false;
            }
        }

        if self.confirm_exit {
            egui::Modal::new(egui::Id::new("clean-confirmation")).show(context, |ui| {
                ui.heading("Force quit MetaClean?");
                ui.add_space(8.0);
                ui.label(
                    "There are currently jobs running, closing the app might corrupt \
                    the files currently being processed.",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.confirm_exit = false;
                    }
                    if ui.button("Quit").clicked() {
                        self.force_exit = true;
                        context.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
        }

        context.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

impl MetaCleanApp {

    fn show_status (ui: &mut egui::Ui, entry: &FileEntry, short: bool) {

        let shorten = |s: &'static str| {
            let text = if short {
                s.char_range(0..1).to_owned()
            } else {
                s.to_owned()
            };

            let out = egui::RichText::new(text);

            if short {
                out.size(20.0).strong()
            } else {
                out
            }
        };

        let mut render = | color, text | {
            ui.colored_label(color, shorten(text));
        };

        if entry.status.contains("Cleaning") {
            ui.spinner();
            return
        }

        if entry.status.contains("Cleaned") {
            render(egui::Color32::GREEN, "Clean");
            return
        }

        if let Some(m) = &entry.mat2_metadata {
            if m.len() > 0 {
                render(egui::Color32::RED, "Dirty");
            } else {
                render(egui::Color32::GREEN, "Clean");
            }

            return
        }

        if entry.status.contains("fail") || !entry.cleanable.map_or(true, |c| c) {
            render(egui::Color32::YELLOW, "Error");
            return
        }

        ui.spinner();
    }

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
        let mat2_metadata = entry.mat2_metadata.clone();
        let exiftool_metadata = entry.exiftool_metadata.clone();
        let cleanable = entry.cleanable;
        let status = entry.status.clone();

        let mut close = false;

        ui.vertical(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);

            ui.horizontal(|ui| {
                egui::Sides::new().show(
                    ui,
                    |ui| {
                        ui.heading(path.file_name().unwrap_or_default().to_string_lossy());
                    },
                    |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        if ui.button("Close Details").clicked() {
                            close = true;
                        }
                    },
                )
            });

            if close {
                self.selected = None;
                return;
            }
            ui.label(egui::RichText::new(path.display().to_string()).monospace());
            ui.horizontal(|ui| {
                Self::show_status(ui, entry, false);
                ui.label(&status);
            });
        });

        ui.separator();

        ui.horizontal(|ui| {
            egui::Sides::new().show(
                ui,
                |ui| {
                    ui.heading(format!("Problematic metadata ({})", mat2_metadata.as_ref().map_or(0, |m| m.len())));
                },
                |ui| {
                    let can_clean = !self.busy && cleanable.is_some() && cleanable.unwrap();
                    if ui
                        .add_enabled(can_clean, egui::Button::new("Clean this file"))
                        .clicked()
                    {
                        self.request_clean(CleanTarget::One(index));
                    }
                }
            )
        });

        egui::ScrollArea::vertical()
            .id_salt(("details", index))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.vertical_centered_justified(|ui|{

                    mat2_metadata.map(|metadata| {
                        for (i, item) in metadata.iter().enumerate() {
                            egui::CollapsingHeader::new(egui::RichText::new(&item.key).strong())
                                .default_open(true)
                                .id_salt(format!("mat2-{}-{}", i, &item.key))
                                .show(ui, |ui| {
                                    ui.label(&item.value)
                                });
                        }
                    });

                    ui.add_space(12.0);
                    ui.separator();
                    ui.horizontal(|ui| ui.heading("More metadata (ExifTool)"));

                    match exiftool_metadata {
                        None => {
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                let inspect_button = ui.add_enabled(
                                    !self.busy && exiftool_metadata.is_none(),
                                    egui::Button::new("Check with ExifTool"),
                                );
                                if inspect_button.clicked() {
                                    self.inspect_all_metadata(index);
                                }
                            });
                            ui.add_space(8.0);
                        }

                        Some(metadata) => {
                            if metadata.is_empty() {
                                ui.label("No metadata reported by ExifTool.");
                            } else {
                                ui.horizontal(|ui| ui.label(format!("{} items found", metadata.len())));

                                for (i, item) in metadata.iter().enumerate() {
                                    egui::CollapsingHeader::new(egui::RichText::new(&item.key).strong())
                                        .default_open(true)
                                        .id_salt(format!("exif-{}-{}", i, &item.key))
                                        .show(ui, |ui| {
                                            ui.label(&item.value)
                                        });
                                }
                            }
                        }
                    };
                });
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

    if text.starts_with("[-]") {
        return Err("Unsupported file format".to_owned());
    }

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
    // Only regular files can be passed to the in-place cleaner.
    let file_type = fs::symlink_metadata(path)
        .map_err(|error| format!("Could not access {}: {error}", path.display()))?
        .file_type();

    if file_type.is_symlink() || !file_type.is_file() {
        return Err("Only regular files can be cleaned.".to_owned());
    }

    // Create the backup before MAT2 modifies the original, if requested.
    let backup_path = if keep_backup {
        Some(
            create_backup(path)
                .map_err(|error| format!("Could not create original-file backup: {error}"))?,
        )
    } else {
        None
    };

    // MAT2's in-place mode operates directly on the selected original.
    let error_with_backup = |error: String| match backup_path.as_ref() {
        Some(backup) => format!("{error} (backup: {})", backup.display()),
        None => error,
    };
    let output = Command::new("mat2")
        .arg("--inplace")
        .arg(path)
        .output()
        .map_err(|error| {
            error_with_backup(format!(
                "Could not run MAT2: {error}. Install MAT2 and try again."
            ))
        })?;
    if !output.status.success() {
        return Err(error_with_backup(command_error(&output)));
    }

    // Re-inspect the modified file so the UI can report remaining entries.
    let remaining = inspect_problematic(path);
    Ok(CleanOutcome {
        remaining,
        backup_path,
    })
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

        if candidate.exists() {
            continue
        }

        match fs::copy(original, &candidate) {
            Ok(_) => return Ok(candidate),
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
        assert_eq!(selected_after_removal(Some(2), 1), Some(1));
        assert_eq!(selected_after_removal(Some(1), 1), None);
        assert_eq!(selected_after_removal(Some(2), 2), None);
        assert_eq!(selected_after_removal(Some(0), 2), Some(0));
        assert_eq!(selected_after_removal(Some(0), 0), None);
    }
}
