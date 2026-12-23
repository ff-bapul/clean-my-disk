//! The window: pick folders, watch the progress bar, choose copies, move them to the Trash.

use crate::clean::{self, Keep, Outcome, is_plain_repeat};
use crate::progress::Progress;
use crate::scan::{self, FileInfo, Group, Scan};
use crate::human;
use crate::system::{self, DiskUse};
use anyhow::Result;
use eframe::egui::{self, Align, Color32, Layout, RichText};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant, SystemTime};
use sysinfo::Disks;

pub fn run() -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Clean My Disk")
            // An empty icon keeps the one from the app package.
            .with_icon(egui::IconData::default())
            .with_inner_size([900.0, 640.0])
            .with_min_inner_size([620.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native("clean_my_disk", options, Box::new(|cc| {
        add_fallback_font(&cc.egui_ctx);
        set_style(&cc.egui_ctx);
        Ok(Box::new(App::new(system::move_to_trash)))
    }))
        .map_err(|e| anyhow::anyhow!("cannot open the window: {e}"))
}

/// Work running on another thread, so the window stays responsive.
struct Job<T> {
    progress: Arc<Progress>,
    result: Receiver<T>,
}

impl<T: Send + 'static> Job<T> {
    fn start(ctx: &egui::Context, work: impl FnOnce(&Progress) -> T + Send + 'static) -> Self {
        let progress = Arc::new(Progress::default());
        let (tx, result) = channel();
        let (p, ctx) = (progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work(&p));
            ctx.request_repaint();
        });
        Job { progress, result }
    }
}

enum State {
    Ready,
    Scanning(Job<Result<Scan>>),
    Cleaning(Job<Outcome>),
}

/// A group and which of its files are ticked. The first file is always the one kept.
struct Choice {
    group: Group,
    ticked: Vec<bool>,
}

/// A drive's usage before the first cleanup, and how much has been moved since.
struct DiskReport {
    before: DiskUse,
    moved: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Selection {
    /// Plain repeats: same folder and same name apart from a number.
    Safe,
    All,
    /// Whatever the user has ticked.
    Own,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Duplicates,
    Biggest,
}

pub struct App {
    tab: Tab,
    /// The biggest files, and whether each is ticked.
    largest: Vec<(FileInfo, bool)>,
    selection: Selection,
    folders: Vec<PathBuf>,
    state: State,
    choices: Vec<Choice>,
    message: String,
    problems: Vec<String>,
    moved: Vec<PathBuf>,
    confirming: bool,
    remove: fn(&Path) -> Result<()>,
    min_size: u64,
    disks: Disks,
    disks_read: Instant,
    reports: Vec<DiskReport>,
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.show(ctx);
    }
}

impl App {
    fn new(remove: fn(&Path) -> Result<()>) -> Self {
        App {
            tab: Tab::Duplicates,
            largest: Vec::new(),
            selection: Selection::Safe,
            folders: vec![system::main_drive()],
            state: State::Ready,
            choices: Vec::new(),
            message: "Press Scan to check the whole drive, or choose a folder. Nothing moves until you confirm.".into(),
            problems: Vec::new(),
            moved: Vec::new(),
            confirming: false,
            remove,
            min_size: 1,
            disks: Disks::new_with_refreshed_list(),
            disks_read: Instant::now(),
            reports: Vec::new(),
        }
    }

    fn show(&mut self, ctx: &egui::Context) {
        self.collect_results();
        self.take_dropped(ctx);
        egui::TopBottomPanel::top("folders").show(ctx, |ui| {
            ui.add_space(8.0);
            self.folder_bar(ui);
            ui.add_space(4.0);
            self.status(ui);
            self.disk_report(ui);
            if self.has_results() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::Duplicates, "Duplicates");
                    ui.selectable_value(&mut self.tab, Tab::Biggest, "Biggest files");
                });
            }
            ui.add_space(8.0);
        });
        let has_actions = match self.tab {
            Tab::Duplicates => !self.choices.is_empty(),
            Tab::Biggest => !self.largest.is_empty(),
        };
        if has_actions {
            egui::TopBottomPanel::bottom("actions").show(ctx, |ui| {
                ui.add_space(8.0);
                match self.tab {
                    Tab::Duplicates => self.action_bar(ui),
                    Tab::Biggest => {
                        ui.strong("These are your biggest files, not duplicates.");
                        ui.label("A file you move may be your only copy. Use Show to check it first.");
                        ui.horizontal(|ui| self.move_button(ui, "Tick the files you no longer need."));
                    }
                }
                ui.add_space(8.0);
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            if !self.has_results() {
                if self.is_ready() && self.reports.is_empty() {
                    self.start_page(ui);
                }
            } else if self.tab == Tab::Biggest {
                self.biggest(ui);
            } else if self.choices.is_empty() {
                ui.weak("No duplicates left in this list.");
            } else {
                self.results(ui);
            }
        });
        if self.confirming {
            self.confirm(ctx);
        }
        if self.is_ready() && ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            drop_overlay(ctx);
        }
    }

    fn is_ready(&self) -> bool {
        matches!(self.state, State::Ready)
    }

    fn has_results(&self) -> bool {
        !self.choices.is_empty() || !self.largest.is_empty()
    }

    fn clear_results(&mut self) {
        self.choices.clear();
        self.largest.clear();
        self.problems.clear();
    }

    /// Files ticked for the Trash in the open tab, and their total size.
    fn ticked(&self) -> (usize, u64) {
        if self.tab == Tab::Biggest {
            let ticked = self.largest.iter().filter(|(_, ticked)| *ticked);
            return ticked.fold((0, 0), |(count, bytes), (f, _)| (count + 1, bytes + f.size));
        }
        self.choices.iter().fold((0, 0), |(count, bytes), c| {
            let n = c.ticked.iter().filter(|t| **t).count();
            (count + n, bytes + n as u64 * c.group.size)
        })
    }

    fn collect_results(&mut self) {
        const CRASHED: &str = "The work stopped unexpectedly. Please scan again.";
        match &self.state {
            State::Ready => {}
            State::Scanning(job) => match job.result.try_recv() {
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.finish(CRASHED.into()),
                Ok(Err(_)) if job.progress.is_cancelled() => self.finish("Scan cancelled.".into()),
                Ok(Err(e)) => self.finish(format!("Scan failed: {e:#}")),
                Ok(Ok(scan)) => self.show_scan(scan),
            },
            State::Cleaning(job) => match job.result.try_recv() {
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.clear_results();
                    self.finish(CRASHED.into());
                }
                Ok(out) => {
                    let stopped = if job.progress.is_cancelled() { "Stopped. " } else { "" };
                    self.finish(format!(
                        "{stopped}Moved {} ({}) to the Trash.",
                        files(out.removed.len()),
                        human(out.bytes)
                    ));
                    self.drop_moved(out);
                }
            },
        }
    }

    fn finish(&mut self, message: String) {
        self.state = State::Ready;
        self.message = message;
    }

    fn show_scan(&mut self, scan: Scan) {
        self.choices = scan
            .groups
            .into_iter()
            .map(|mut group| {
                clean::order(&mut group.files, Keep::Oldest, &[]);
                Choice { ticked: vec![false; group.files.len()], group }
            })
            .collect();
        self.select(Selection::Safe);
        self.problems = scan.warnings;
        self.largest = scan.largest.into_iter().map(|f| (f, false)).collect();
        let extra: usize = self.choices.iter().map(|c| c.group.files.len() - 1).sum();
        let bytes = self.choices.iter().map(|c| c.group.size * (c.group.files.len() as u64 - 1)).sum();
        self.finish(if extra == 0 {
            format!("{} files scanned. No duplicates found.", scan.files_seen)
        } else {
            format!("{} files scanned. {extra} extra copies use {}.", scan.files_seen, human(bytes))
        });
    }

    fn drop_moved(&mut self, out: Outcome) {
        let gone: HashSet<&PathBuf> = out.removed.iter().collect();
        let mut moved: HashMap<PathBuf, u64> = HashMap::new();
        // A file can be in both tabs, so collect the sizes by path first.
        let duplicates = self.choices.iter().flat_map(|c| &c.group.files);
        let sizes: HashMap<&PathBuf, u64> = duplicates
            .chain(self.largest.iter().map(|(f, _)| f))
            .filter(|f| gone.contains(&f.path))
            .map(|f| (&f.path, f.size))
            .collect();
        for (path, size) in sizes {
            if let Some(disk) = system::disk_use(&self.disks, path) {
                *moved.entry(disk.mount).or_default() += size;
            }
        }
        for r in &mut self.reports {
            r.moved += moved.get(&r.before.mount).copied().unwrap_or(0);
        }
        self.reports.retain(|r| r.moved > 0);
        self.refresh_disks();
        for c in &mut self.choices {
            c.group.files.retain(|f| !gone.contains(&f.path));
            c.ticked = vec![false; c.group.files.len()];
        }
        self.choices.retain(|c| c.group.files.len() > 1);
        self.selection = Selection::Own;
        self.largest.retain(|(f, _)| !gone.contains(&f.path));
        self.problems = out.errors;
        self.moved.extend(out.removed);
    }

    fn select(&mut self, selection: Selection) {
        self.selection = selection;
        match selection {
            Selection::Safe => self.tick(is_plain_repeat),
            Selection::All => self.tick(|_, _| true),
            Selection::Own => {} // Start from the current ticks.
        }
    }

    /// Tick each extra copy for which `rule(kept, extra)` holds, and untick the rest.
    fn tick(&mut self, rule: impl Fn(&Path, &Path) -> bool) {
        for c in &mut self.choices {
            let files = &c.group.files;
            c.ticked = (0..files.len()).map(|i| i > 0 && rule(&files[0].path, &files[i].path)).collect();
        }
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        self.clear_results();
        let folders = self.folders.clone();
        let min_size = self.min_size;
        self.state = State::Scanning(Job::start(ctx, move |p| {
            scan::find_duplicates(&folders, &scan::Options { min_size, all: false }, p)
        }));
    }

    fn start_clean(&mut self, ctx: &egui::Context) {
        let remove = self.remove;
        if self.tab == Tab::Biggest {
            let files: Vec<FileInfo> =
                self.largest.iter().filter(|(_, ticked)| *ticked).map(|(f, _)| f.clone()).collect();
            self.note_disks(files.iter());
            self.state = State::Cleaning(Job::start(ctx, move |p| clean::trash_files(&files, p, remove)));
            return;
        }
        let groups: Vec<Group> = self
            .choices
            .iter()
            .filter(|c| c.ticked.contains(&true))
            .map(|c| {
                let mut group = c.group.clone();
                let mut i = 0;
                group.files.retain(|_| {
                    i += 1;
                    i == 1 || c.ticked[i - 1]
                });
                group
            })
            .collect();
        self.note_disks(groups.iter().flat_map(|g| &g.files[1..]));
        self.state = State::Cleaning(Job::start(ctx, move |p| clean::clean(&groups, p, remove)));
    }

    /// Remember how full the drives of these files are before the first cleanup.
    fn note_disks<'a>(&mut self, files: impl Iterator<Item = &'a FileInfo>) {
        self.refresh_disks();
        for file in files {
            if let Some(before) = system::disk_use(&self.disks, &file.path)
                && !self.reports.iter().any(|r| r.before.mount == before.mount)
            {
                self.reports.push(DiskReport { before, moved: 0 });
            }
        }
    }

    fn refresh_disks(&mut self) {
        self.disks.refresh(true);
        self.disks_read = Instant::now();
    }

    /// Scan these folders from now on, in place of the earlier ones and their results.
    fn set_folders(&mut self, folders: Vec<PathBuf>) {
        if folders.is_empty() {
            return;
        }
        self.folders = folders;
        self.clear_results();
        self.message = "Press Scan to look for duplicates.".into();
    }

    /// Folders or drives dragged onto the window.
    fn take_dropped(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() || !self.is_ready() || self.confirming {
            return;
        }
        let folders: Vec<_> = dropped.into_iter().filter_map(|f| f.path).filter(|p| p.is_dir()).collect();
        if folders.is_empty() {
            self.message = "Please drop a folder or a drive, not a file.".into();
        }
        self.set_folders(folders);
    }

    /// Usage of each cleaned drive before the cleanup, now, and once the Trash is emptied.
    fn disk_report(&mut self, ui: &mut egui::Ui) {
        if self.reports.is_empty() || !self.is_ready() {
            return;
        }
        const REFRESH: Duration = Duration::from_secs(2);
        if self.disks_read.elapsed() > REFRESH {
            self.refresh_disks();
        }
        ui.ctx().request_repaint_after(REFRESH);
        for r in &self.reports {
            let before = &r.before;
            let now = system::disk_use(&self.disks, &before.mount).map_or(before.used, |d| d.used);
            let after_label = format!("After emptying the Trash (about {} less)", human(r.moved));
            ui.add_space(6.0);
            ui.strong(format!("Disk usage of {}", drive_name(&before.mount)));
            egui::Grid::new(&before.mount).num_columns(2).show(ui, |ui| {
                for (label, used) in [
                    ("Before cleanup", before.used),
                    ("Now", now),
                    (after_label.as_str(), before.used.saturating_sub(r.moved)),
                ] {
                    ui.label(label);
                    let text = format!("{} used of {}", human(used), human(before.total));
                    ui.add(egui::ProgressBar::new(used as f32 / before.total as f32).text(text));
                    ui.end_row();
                }
            });
        }
        ui.horizontal(|ui| {
            ui.label("Moved files still take up space until you empty the Trash.");
            if ui.button("Open Trash").clicked() {
                system::open_trash();
            }
        });
    }

    fn folder_bar(&mut self, ui: &mut egui::Ui) {
        let ready = self.is_ready();
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(ready, egui::Button::new("Choose folder…")).clicked()
                && let Some(picked) = rfd::FileDialog::new().pick_folders()
            {
                self.set_folders(picked);
            }
            let scan = primary("Scan");
            if ui.add_enabled(ready && !self.folders.is_empty(), scan).clicked() {
                self.start_scan(ui.ctx());
            }
            let is_whole_drive = self.folders == [system::main_drive()];
            if ui.add_enabled(ready && !is_whole_drive, egui::Button::new("Whole drive")).clicked() {
                self.set_folders(vec![system::main_drive()]);
            }
            ui.add_enabled_ui(ready, |ui| {
                let sizes = [(1, "Any size"), (100_000, "Over 100 KB"), (1_000_000, "Over 1 MB"), (10_000_000, "Over 10 MB")];
                let current = sizes.iter().find(|s| s.0 == self.min_size).map_or("", |s| s.1);
                egui::ComboBox::from_id_salt("size").selected_text(current).show_ui(ui, |ui| {
                    for (size, name) in sizes {
                        ui.selectable_value(&mut self.min_size, size, name);
                    }
                });
            });
            let mut removed = None;
            for (i, folder) in self.folders.iter().enumerate() {
                ui.separator();
                ui.label(drive_name(folder));
                // Only useful when several folders were chosen together.
                if self.folders.len() > 1
                    && ui.add_enabled(ready, egui::Button::new("Remove").small()).clicked()
                {
                    removed = Some(i);
                }
            }
            if let Some(i) = removed {
                let mut folders = self.folders.clone();
                folders.remove(i);
                self.set_folders(folders);
            }
        });
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        let (progress, scanning) = match &self.state {
            State::Ready => {
                ui.label(&self.message);
                self.details(ui);
                return;
            }
            State::Scanning(job) => (&job.progress, true),
            State::Cleaning(job) => (&job.progress, false),
        };
        let (done, total) = (progress.done(), progress.total());
        ui.horizontal(|ui| {
            ui.label(progress.step());
            if ui.button(if scanning { "Cancel" } else { "Stop" }).clicked() {
                progress.cancel();
            }
        });
        // While looking for files the total is unknown, so show a count instead.
        let bar = if total == 0 {
            egui::ProgressBar::new(0.0).text(format!("{done} files found")).animate(true)
        } else {
            let part = (done as f32 / total as f32).min(1.0);
            egui::ProgressBar::new(part).text(format!(
                "{:.0}%   {} of {}",
                part * 100.0,
                human(done.min(total)),
                human(total)
            ))
        };
        ui.add(bar);
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }

    fn details(&self, ui: &mut egui::Ui) {
        if !self.problems.is_empty() {
            let title = format!("{} could not be handled", files(self.problems.len()));
            egui::CollapsingHeader::new(RichText::new(title).color(ui.visuals().warn_fg_color))
                .id_salt("problems")
                .show(ui, |ui| list(ui, self.problems.iter().map(String::as_str)));
        }
        if !self.moved.is_empty() {
            let paths: Vec<_> = self.moved.iter().map(|p| p.display().to_string()).collect();
            egui::CollapsingHeader::new(format!("Where the {} came from", files(paths.len())))
                .id_salt("moved")
                .show(ui, |ui| {
                    if ui.button("Copy list").clicked() {
                        ui.ctx().copy_text(paths.join("\n"));
                    }
                    list(ui, paths.iter().map(String::as_str));
                });
        }
    }

    fn action_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(self.is_ready(), |ui| {
            ui.strong("Which copies should go to the Trash?");
            for (choice, name, meaning) in [
                (
                    Selection::Safe,
                    "Safe copies only (recommended)",
                    "Copies next to the original, like \"photo (1).jpg\" beside \"photo.jpg\".",
                ),
                (
                    Selection::All,
                    "All duplicates",
                    "Also copies in other folders or with other names. Check the list first.",
                ),
                (Selection::Own, "Let me choose", "Tick the files yourself in the list above."),
            ] {
                ui.horizontal(|ui| {
                    if ui.radio(self.selection == choice, name).clicked() {
                        self.select(choice);
                    }
                    ui.weak(meaning);
                });
            }
            ui.horizontal(|ui| self.move_button(ui, "One copy of every file is always kept."));
        });
    }

    fn move_button(&mut self, ui: &mut egui::Ui, note: &str) {
        let (count, bytes) = self.ticked();
        ui.label(note);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let text = if count == 0 {
                "Nothing ticked yet".to_owned()
            } else {
                format!("Move {count} to Trash ({})", human(bytes))
            };
            if ui.add_enabled(count > 0 && self.is_ready(), primary(&text)).clicked() {
                self.confirming = true;
            }
        });
    }

    fn biggest(&mut self, ui: &mut egui::Ui) {
        let ready = self.is_ready();
        let height = ui.spacing().interact_size.y;
        let top = self.largest.first().map_or(1, |(f, _)| f.size.max(1));
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, height, self.largest.len(), |ui, range| {
            for (file, ticked) in &mut self.largest[range] {
                ui.horizontal(|ui| {
                    ui.set_min_height(height);
                    ui.add_enabled(ready, egui::Checkbox::new(ticked, "Trash"));
                    // The bar compares each file with the biggest one.
                    let share = file.size as f32 / top as f32;
                    ui.add(egui::ProgressBar::new(share).desired_width(130.0).corner_radius(3.0).text(human(file.size)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Show").on_hover_text("Show in its folder").clicked() {
                            system::reveal(&file.path);
                        }
                        ui.weak(age(file.modified)).on_hover_text("When the file was last changed");
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let text = name_then_folder(ui, &file.path);
                            ui.add(egui::Label::new(text).truncate())
                                .on_hover_text(file.path.display().to_string());
                        });
                    });
                });
            }
        });
    }

    fn results(&mut self, ui: &mut egui::Ui) {
        let ready = self.is_ready();
        let keep_color = if ui.visuals().dark_mode {
            Color32::from_rgb(110, 200, 130)
        } else {
            Color32::from_rgb(20, 120, 50)
        };
        // One line per group title and per file, all the same height, so only the
        // visible lines are drawn however long the list is.
        let lines: Vec<(usize, Option<usize>)> = (self.choices.iter().enumerate())
            .flat_map(|(g, c)| {
                std::iter::once((g, None)).chain((0..c.group.files.len()).map(move |f| (g, Some(f))))
            })
            .collect();
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, height, lines.len(), |ui, range| {
            for &(g, file) in &lines[range] {
                let Choice { group, ticked } = &mut self.choices[g];
                ui.horizontal(|ui| {
                    ui.set_min_height(height);
                    let Some(f) = file else {
                        ui.strong(format!("Same file saved {} times, {} each", group.files.len(), human(group.size)));
                        return;
                    };
                    let path = group.files[f].path.clone();
                    ui.add_space(12.0);
                    ui.allocate_ui_with_layout([54.0, height].into(), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_min_width(54.0);
                        if f == 0 {
                            ui.colored_label(keep_color, "Keep");
                        } else {
                            if ui.add_enabled(ready, egui::Checkbox::new(&mut ticked[f], "Trash")).changed() {
                                self.selection = Selection::Own;
                            }
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Show").on_hover_text("Show in its folder").clicked() {
                            system::reveal(&path);
                        }
                        // The old kept copy takes over this line, and its tick.
                        if f > 0 && ui.add_enabled(ready, egui::Button::new("Keep this instead").small()).clicked() {
                            group.files.swap(0, f);
                            self.selection = Selection::Own;
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let text = name_then_folder(ui, &path);
                            ui.add(egui::Label::new(text).truncate())
                                .on_hover_text(path.display().to_string());
                        });
                    });
                });
            }
        });
    }

    fn start_page(&self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 130.0).max(8.0));
            egui::Frame::group(ui.style()).inner_margin(24.0).corner_radius(12.0).show(ui, |ui| {
                ui.set_width(480.0);
                ui.heading("Drag a folder or a drive here");
                ui.add_space(8.0);
                ui.label("Or press Scan to check what is selected above.");
                ui.add_space(8.0);
                ui.weak(
                    "System folders, installed apps, hidden files and code projects are skipped. \
                     Files are only compared on this computer.",
                );
                let disk = self.folders.first().and_then(|f| system::disk_use(&self.disks, f));
                if let Some(d) = disk {
                    ui.add_space(16.0);
                    let text = format!("{} used of {}", human(d.used), human(d.total));
                    ui.add(egui::ProgressBar::new(d.used as f32 / d.total as f32).text(text));
                }
            });
        });
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        let (count, bytes) = self.ticked();
        let modal = egui::Modal::new("confirm".into()).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading(format!("Move {} to the Trash?", files(count)));
            ui.label(format!("This selection uses {}.", human(bytes)));
            if self.tab == Tab::Biggest {
                let warn = ui.visuals().warn_fg_color;
                ui.colored_label(warn, "These may be your only copies. Nothing is kept in their place.");
            } else {
                ui.label("One copy of each stays where it is.");
            }
            ui.label("The space is freed when you empty the Trash.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    self.confirming = false;
                }
                if ui.add(primary("Move to Trash")).clicked() {
                    self.confirming = false;
                    self.start_clean(ui.ctx());
                }
            });
        });
        if modal.should_close() {
            self.confirming = false;
        }
    }
}

fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE))
        .fill(Color32::from_rgb(0, 100, 180))
}

fn age(time: SystemTime) -> String {
    let days = time.elapsed().map_or(0, |d| d.as_secs() / 86_400);
    let (n, unit) = match days {
        0 => return "today".into(),
        1..=30 => (days, "day"),
        31..=364 => (days / 30, "month"),
        _ => (days / 365, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn files(n: usize) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

/// The file name in normal text, followed by its folder in a fainter one.
fn name_then_folder(ui: &egui::Ui, path: &Path) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    let mut add = |text: &str, space, color| {
        job.append(text, space, egui::TextFormat::simple(font.clone(), color));
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    add(&name, 0.0, ui.visuals().strong_text_color());
    let folder = path.parent().unwrap_or(path).display().to_string();
    add(&folder, 12.0, ui.visuals().weak_text_color());
    job
}

fn set_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        for (kind, font) in &mut style.text_styles {
            font.size = match kind {
                egui::TextStyle::Heading => 22.0,
                egui::TextStyle::Small => 12.0,
                _ => 15.0,
            };
        }
        style.spacing.button_padding = [10.0, 4.0].into();
        style.spacing.item_spacing = [8.0, 6.0].into();
        style.spacing.interact_size.y = 26.0;
    });
}

fn drive_name(path: &Path) -> String {
    if path == system::main_drive() {
        format!("Whole drive ({})", path.display())
    } else {
        path.display().to_string()
    }
}

fn drop_overlay(ctx: &egui::Context) {
    let layer = egui::LayerId::new(egui::Order::Foreground, "drop".into());
    let (painter, area) = (ctx.layer_painter(layer), ctx.content_rect());
    painter.rect_filled(area, 0.0, Color32::from_black_alpha(190));
    painter.text(
        area.center(),
        egui::Align2::CENTER_CENTER,
        "Drop to scan this folder or drive",
        egui::FontId::proportional(24.0),
        Color32::WHITE,
    );
}

/// The built-in font lacks many scripts that appear in file names.
fn add_fallback_font(ctx: &egui::Context) {
    let Some(bytes) = system::fallback_font() else { return };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("fallback".into(), Arc::new(egui::FontData::from_owned(bytes)));
    for family in fonts.families.values_mut() {
        family.push("fallback".into());
    }
    ctx.set_fonts(fonts);
}

fn list<'a>(ui: &mut egui::Ui, items: impl Iterator<Item = &'a str>) {
    egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
        for item in items {
            ui.label(item);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::fs;

    fn settle(h: &mut Harness<'_, App>) {
        for _ in 0..500 {
            h.run_steps(2);
            if h.state().is_ready() {
                h.run_steps(3);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the work did not finish");
    }

    /// Set APP_SHOTS to a folder to save pictures of the window.
    fn shot(h: &mut Harness<'_, App>, name: &str) {
        if let Some(dir) = std::env::var_os("APP_SHOTS") {
            h.render().unwrap().save(Path::new(&dir).join(name)).unwrap();
        }
    }

    #[test]
    fn scan_choose_confirm_and_move() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        for name in ["report.pdf", "report (1).pdf", "sub/renamed.pdf"] {
            fs::write(root.join(name), b"same content").unwrap();
        }
        // Make the unnumbered file the oldest, so it is the one kept.
        let first = fs::File::options().write(true).open(root.join("report.pdf")).unwrap();
        first.set_modified(std::time::UNIX_EPOCH).unwrap();

        let mut app = App::new(|p| Ok(fs::remove_file(p)?));
        assert_eq!(app.folders, [system::main_drive()]);
        app.set_folders(vec![root.clone()]);
        let mut h = Harness::builder()
            .with_size([900.0, 480.0])
            .build_state(|ctx, app: &mut App| app.show(ctx), app);

        set_style(&h.ctx);
        h.run_steps(2);
        h.get_by_label("Scan").click();
        h.run_steps(2);
        settle(&mut h);
        shot(&mut h, "results.png");
        // Only the plain repeat is ticked at first.
        assert_eq!(h.state().ticked(), (1, 12));
        h.get_by_label("All duplicates").click();
        h.run_steps(2);
        assert_eq!(h.state().ticked(), (2, 24));
        h.get_by_label("Safe copies only (recommended)").click();
        h.run_steps(2);
        assert_eq!(h.state().ticked(), (1, 12));

        h.get_by_label("Move 1 to Trash (12 B)").click();
        h.run_steps(3);
        shot(&mut h, "confirm.png");
        assert!(root.join("report (1).pdf").exists());
        h.get_by_label("Move to Trash").click();
        h.run_steps(2);
        settle(&mut h);
        shot(&mut h, "done.png");

        assert!(root.join("report.pdf").exists());
        assert!(!root.join("report (1).pdf").exists());
        assert!(root.join("sub/renamed.pdf").exists());
        let report = &h.state().reports[0];
        assert_eq!(report.moved, 12);
        assert!(report.before.used > 0 && report.before.used <= report.before.total);
        assert_eq!(h.state().moved, [root.join("report (1).pdf")]);
    }

    #[test]
    fn progress_bar_shows_the_share_done() {
        let mut app = App::new(|_| unreachable!());
        let progress = Arc::new(Progress::default());
        progress.start("Comparing whole files", 2_000_000);
        progress.add(900_000);
        let (_tx, result) = channel();
        app.set_folders(vec!["/Users/me/Downloads".into()]);
        app.state = State::Scanning(Job { progress: progress.clone(), result });
        let mut h = Harness::builder()
            .with_size([900.0, 160.0])
            .build_state(|ctx, app: &mut App| app.show(ctx), app);
        set_style(&h.ctx);
        h.run_steps(3);
        shot(&mut h, "progress.png");
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(progress.is_cancelled());
    }

    #[test]
    fn keep_this_swaps_the_kept_copy() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["a", "bb"] {
            fs::write(tmp.path().join(name), b"x").unwrap();
        }
        let opts = scan::Options { min_size: 1, all: false };
        let found = scan::find_duplicates(&[tmp.path().into()], &opts, &Progress::default()).unwrap();
        let mut app = App::new(|_| unreachable!());
        app.show_scan(found);
        app.tick(|_, _| true);
        let extra = app.choices[0].group.files[1].path.clone();
        let mut h = Harness::builder()
            .with_size([900.0, 560.0])
            .build_state(|ctx, app: &mut App| app.show(ctx), app);
        h.get_by_label("Keep this instead").click();
        h.run_steps(2);
        let c = &h.state().choices[0];
        assert_eq!(c.group.files[0].path, extra);
        assert_eq!(c.ticked, [false, true]);
        assert!(h.state().selection == Selection::Own);
    }

    #[test]
    fn a_new_folder_replaces_the_previous_one() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        fs::write(&file, b"x").unwrap();
        let mut h = Harness::builder()
            .with_size([900.0, 560.0])
            .build_state(|ctx, app: &mut App| app.show(ctx), App::new(|_| unreachable!()));
        let drop = |h: &mut Harness<'_, App>, path: &Path| {
            let file = egui::DroppedFile { path: Some(path.into()), ..Default::default() };
            h.input_mut().dropped_files = vec![file];
            h.run_steps(2);
        };
        set_style(&h.ctx);
        h.run_steps(3);
        shot(&mut h, "start.png");
        drop(&mut h, &file);
        assert_eq!(h.state().folders, [system::main_drive()]);
        drop(&mut h, tmp.path());
        assert_eq!(h.state().folders, [tmp.path()]);

        // Results of the first folder must not stay under the second one.
        for name in ["a", "b"] {
            fs::write(tmp.path().join(name), b"same").unwrap();
        }
        h.get_by_label("Scan").click();
        h.run_steps(2);
        settle(&mut h);
        assert_eq!(h.state().choices.len(), 1);
        let second = tmp.path().join("second");
        fs::create_dir(&second).unwrap();
        drop(&mut h, &second);
        assert_eq!(h.state().folders, [second]);
        assert!(h.state().choices.is_empty());
        assert!(h.query_by_label("Remove").is_none());
    }

    #[test]
    fn biggest_files_are_only_moved_when_ticked() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for (name, size) in [("holiday video.mov", 9_000), ("notes.txt", 40), ("photos.zip", 5_000)] {
            fs::write(root.join(name), vec![1; size]).unwrap();
        }
        let mut app = App::new(|p| Ok(fs::remove_file(p)?));
        app.set_folders(vec![root.clone()]);
        let mut h = Harness::builder()
            .with_size([900.0, 480.0])
            .build_state(|ctx, app: &mut App| app.show(ctx), app);
        set_style(&h.ctx);
        h.run_steps(2);
        h.get_by_label("Scan").click();
        h.run_steps(2);
        settle(&mut h);
        h.get_by_label("Biggest files").click();
        h.run_steps(2);
        assert_eq!(h.state().ticked(), (0, 0));

        h.state_mut().largest[0].1 = true;
        h.run_steps(2);
        shot(&mut h, "biggest.png");
        h.get_by_label("Move 1 to Trash (9.0 KB)").click();
        h.run_steps(3);
        shot(&mut h, "biggest-confirm.png");
        h.get_by_label("Move to Trash").click();
        h.run_steps(2);
        settle(&mut h);
        assert!(!root.join("holiday video.mov").exists());
        assert!(root.join("photos.zip").exists() && root.join("notes.txt").exists());
        assert_eq!(h.state().largest.len(), 2);
        assert_eq!(h.state().reports[0].moved, 9_000);
    }

    /// Draws the pictures in the README: APP_SHOTS=docs cargo test readme_pictures
    #[test]
    fn readme_pictures() {
        let file = |path: &str, size: u64, days: u64| FileInfo {
            path: Path::new("/Users/sam").join(path),
            size,
            modified: SystemTime::now() - Duration::from_secs(days * 86_400),
        };
        let group = |size, paths: &[(&str, u64)]| Group {
            hash: blake3::hash(b""),
            size,
            files: paths.iter().map(|(path, days)| file(path, size, *days)).collect(),
        };
        let scan = Scan {
            groups: vec![
                group(734_000_000, &[("Movies/Beach trip.mov", 420), ("Downloads/Beach trip.mov", 90)]),
                group(48_200_000, &[
                    ("Downloads/Annual report.pdf", 60),
                    ("Downloads/Annual report (1).pdf", 41),
                    ("Downloads/Annual report (2).pdf", 12),
                ]),
                group(6_700_000, &[("Pictures/Sunset.jpg", 800), ("Pictures/Sunset copy.jpg", 300)]),
            ],
            largest: vec![
                file("Downloads/Old laptop backup.zip", 18_400_000_000, 1200),
                file("Movies/Wedding, full version.mov", 9_700_000_000, 700),
                file("Downloads/Installer.dmg", 6_100_000_000, 210),
                file("Documents/Virtual machine.img", 4_300_000_000, 95),
                file("Movies/Beach trip.mov", 734_000_000, 420),
                file("Downloads/Beach trip.mov", 734_000_000, 90),
                file("Music/Recording session.wav", 512_000_000, 33),
            ],
            files_seen: 18_243,
            warnings: Vec::new(),
        };
        let mut app = App::new(|_| unreachable!());
        app.set_folders(vec!["/Users/sam".into()]);
        app.show_scan(scan);
        let mut h = Harness::builder()
            .with_size([900.0, 530.0])
            .with_pixels_per_point(2.0)
            .build_state(|ctx, app: &mut App| app.show(ctx), app);
        set_style(&h.ctx);
        h.run_steps(3);
        assert_eq!(h.state().ticked().0, 3);
        shot(&mut h, "duplicates.png");
        h.state_mut().tab = Tab::Biggest;
        h.state_mut().largest[0].1 = true;
        h.run_steps(3);
        shot(&mut h, "biggest-files.png");
    }
}
