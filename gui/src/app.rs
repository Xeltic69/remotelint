//! The egui window. State logic lives in `state.rs`, the scan thread in
//! `worker.rs`; this file only lays out widgets.

use crate::state::{
    ExportFormat, Filter, OPEN_EXTENSIONS, Settings, Sort, SortColumn, dropped_target, export,
    export_file_name, finding_text, ignore_comment, ignore_hint, is_openable_file, location,
    openable_source, plan_scan, rule_counts, snippet, source_of, summary, visible_rows,
};
use crate::worker::{Decoder, Outcome, ScanJob, ScanResult};
use eframe::egui::{
    self, Align, Color32, CursorIcon, Id, LayerId, Layout, Order, RichText, Sense, Ui, vec2,
};
use egui_extras::{Column, TableBuilder};
use remotelint::rules::find_rule;
use remotelint::{Finding, Level, RULES};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Lines of code shown before and after the finding's line.
const SNIPPET_CONTEXT: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Findings,
    NotAnalysed,
    Warnings,
}

/// What the status line says after something happened.
struct Notice {
    text: String,
    error: bool,
    at: Instant,
}

pub struct RemotelintApp {
    pub settings: Settings,
    decoder: Decoder,
    target: Option<PathBuf>,
    job: Option<ScanJob>,
    result: Option<Box<ScanResult>>,
    filter: Filter,
    sort: Sort,
    rows: Vec<usize>,
    rows_dirty: bool,
    selected: Option<usize>,
    tab: Tab,
    /// Source of the selected finding (finding index, source or error).
    source: Option<(usize, Result<String, String>)>,
    notice: Option<Notice>,
}

impl RemotelintApp {
    pub fn new(settings: Settings, decoder: Decoder) -> Self {
        RemotelintApp {
            settings,
            decoder,
            target: None,
            job: None,
            result: None,
            filter: Filter::default(),
            sort: Sort::default(),
            rows: Vec::new(),
            rows_dirty: false,
            selected: None,
            tab: Tab::Findings,
            source: None,
            notice: None,
        }
    }

    fn notify(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    /// Scan `path` (a file or folder chosen, dropped or picked from the
    /// recent list).
    pub fn open(&mut self, ctx: &egui::Context, path: PathBuf) {
        // Absolute, so that a path given by a bare name
        // (`remotelint-gui MyGame.rbxlx`) still works from the Recent list
        // and in the detail pane.
        let path = std::path::absolute(&path).unwrap_or(path);
        if path.is_file() && !is_openable_file(&path) {
            self.notify(
                format!(
                    "{} is not a file remotelint can scan (.{} or a Rojo project file)",
                    path.display(),
                    OPEN_EXTENSIONS.join(", .")
                ),
                true,
            );
            return;
        }
        // A path that cannot be scanned (missing, broken remotelint.toml)
        // leaves the current target, its result and the Recent list alone.
        if let Err(e) = plan_scan(&path, self.settings.include_client) {
            self.notify(format!("Cannot scan: {e}"), true);
            return;
        }
        self.settings.remember(&path);
        self.target = Some(path);
        self.start_scan(ctx);
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        let Some(target) = self.target.clone() else {
            return;
        };
        if let Some(job) = &self.job {
            job.cancel();
        }
        let repaint_ctx = ctx.clone();
        self.job = Some(ScanJob::start(
            target,
            self.settings.include_client,
            self.decoder.clone(),
            move || repaint_ctx.request_repaint(),
        ));
        self.notice = None;
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else {
            return;
        };
        let Some(outcome) = job.poll() else {
            return;
        };
        self.job = None;
        match outcome {
            Outcome::Finished(result) => {
                let n = result.report.findings.len();
                self.notify(
                    format!(
                        "Scan finished in {:.1} s: {n} finding{}",
                        result.elapsed.as_secs_f32(),
                        if n == 1 { "" } else { "s" }
                    ),
                    false,
                );
                let stale = result.include_client != self.settings.include_client;
                self.result = Some(result);
                self.selected = None;
                self.source = None;
                self.rows_dirty = true;
                self.tab = Tab::Findings;
                // The result must match the checkbox: scan again if it
                // changed while this scan ran.
                if stale {
                    self.start_scan(ctx);
                }
            }
            Outcome::Cancelled => self.notify("Scan cancelled", false),
            Outcome::Failed(e) => {
                // Never show a result under another target's name.
                if self.result.as_ref().map(|r| &r.target) != self.target.as_ref() {
                    self.result = None;
                    self.rows_dirty = true;
                    self.selected = None;
                    self.source = None;
                }
                self.notify(format!("Scan failed: {e}"), true);
            }
        }
    }

    fn refresh_rows(&mut self) {
        if !self.rows_dirty {
            return;
        }
        self.rows_dirty = false;
        self.rows = match &self.result {
            Some(r) => visible_rows(&r.report.findings, &self.filter, self.sort),
            None => Vec::new(),
        };
        if self.selected.is_some_and(|s| !self.rows.contains(&s)) {
            self.selected = None;
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some((first, note)) = dropped_target(&dropped) {
            self.open(ctx, first);
            if let Some(note) = note
                && !self.notice.as_ref().is_some_and(|n| n.error)
            {
                self.notify(note, false);
            }
        }
    }

    fn export(&mut self, format: ExportFormat) {
        let Some(result) = &self.result else {
            return;
        };
        let text = match export(&result.report, format) {
            Ok(t) => t,
            Err(e) => return self.notify(e, true),
        };
        let dialog = rfd::FileDialog::new()
            .set_title(format!("Export {}", format.label()))
            .add_filter(format.label(), &[format.extension()])
            .set_file_name(export_file_name(&result.target, format))
            .set_directory(&result.base);
        let Some(path) = dialog.save_file() else {
            return;
        };
        match std::fs::write(&path, text) {
            Ok(()) => self.notify(format!("Saved {}", path.display()), false),
            Err(e) => self.notify(format!("Cannot write {}: {e}", path.display()), true),
        }
    }

    /// Draw one frame. Kept free of `eframe::Frame` so that it also runs in a
    /// headless test.
    pub fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.poll_job(&ctx);
        self.handle_drops(&ctx);
        self.refresh_rows();
        if let Some(n) = &self.notice
            && !n.error
            && n.at.elapsed() > Duration::from_secs(10)
        {
            self.notice = None;
        }

        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui, &ctx));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if self.result.is_some() && self.tab == Tab::Findings {
            egui::Panel::right("detail")
                .resizable(true)
                .default_size(460.0)
                .min_size(280.0)
                .show(ui, |ui| self.detail(ui, &ctx));
        }
        egui::CentralPanel::default().show(ui, |ui| self.central(ui));
        drop_overlay(&ctx);
    }

    fn toolbar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let big = |text: &str| {
                egui::Button::new(RichText::new(text).size(17.0)).min_size(vec2(130.0, 34.0))
            };
            let busy = self.job.is_some();
            if ui
                .add_enabled(!busy, big("Open file…"))
                .on_hover_text("A place or model file saved from Studio (.rbxl, .rbxlx, .rbxm, .rbxmx) or a Luau script")
                .clicked()
                && let Some(p) = rfd::FileDialog::new()
                    .set_title("Open a Roblox place, model or script")
                    .add_filter("Roblox place, model or script", OPEN_EXTENSIONS)
                    .add_filter("Rojo project", &["json", "jsonc"])
                    .pick_file()
            {
                self.open(ctx, p);
            }
            if ui
                .add_enabled(!busy, big("Open folder…"))
                .on_hover_text("A Rojo project (the folder with default.project.json) or any folder with scripts")
                .clicked()
                && let Some(p) = rfd::FileDialog::new()
                    .set_title("Open a Rojo project or folder")
                    .pick_folder()
            {
                self.open(ctx, p);
            }
            if busy {
                let cancelling = self.job.as_ref().is_some_and(ScanJob::is_cancelling);
                if ui
                    .add_enabled(!cancelling, big("Cancel"))
                    .clicked()
                    && let Some(job) = &self.job
                {
                    job.cancel();
                }
            } else if ui
                .add_enabled(self.target.is_some(), big("Scan"))
                .on_hover_text("Scan the chosen file or folder again")
                .clicked()
            {
                self.start_scan(ctx);
            }
            ui.separator();
            let mut chosen = None;
            ui.add_enabled_ui(!busy && !self.settings.recent.is_empty(), |ui| {
                egui::ComboBox::from_id_salt("recent")
                    .selected_text("Recent")
                    .width(90.0)
                    .show_ui(ui, |ui| {
                        for r in &self.settings.recent {
                            if ui.selectable_label(false, r.as_str()).clicked() {
                                chosen = Some(PathBuf::from(r));
                            }
                        }
                    });
            });
            if let Some(p) = chosen {
                self.open(ctx, p);
            }
            // Disabled while scanning, like the other controls: the result
            // on screen always matches the checkbox.
            if ui
                .add_enabled(
                    !busy,
                    egui::Checkbox::new(&mut self.settings.include_client, "Include client scripts"),
                )
                .on_hover_text("Also scan LocalScripts and client folders (--include-client)")
                .changed()
                && self.target.is_some()
                && !busy
            {
                self.start_scan(ctx);
            }
            ui.separator();
            let has_result = self.result.is_some() && !busy;
            for format in [ExportFormat::Json, ExportFormat::Sarif] {
                if ui
                    .add_enabled(has_result, egui::Button::new(format!("Export {}…", format.label())))
                    .on_hover_text(format!(
                        "Save the full report as {} (the same file as remotelint --format {})",
                        format.label(),
                        format.extension()
                    ))
                    .clicked()
                {
                    self.export(format);
                }
            }
        });
        ui.add_space(4.0);
        if let Some(t) = &self.target {
            ui.horizontal(|ui| {
                ui.label("Target:");
                ui.label(RichText::new(t.display().to_string()).monospace());
                if let Some(cfg) = self.result.as_ref().and_then(|r| r.config_file.as_ref()) {
                    ui.label(format!("· using {}", file_name(cfg)))
                        .on_hover_text(cfg.display().to_string());
                }
            });
        }
        if let Some(job) = &self.job {
            let p = job.progress();
            let frac = if p.total == 0 {
                0.0
            } else {
                p.done as f32 / p.total as f32
            };
            let text = if job.is_cancelling() {
                "Cancelling…".to_string()
            } else if p.total == 0 {
                "Looking for scripts…".to_string()
            } else {
                format!("{}/{} · {}", p.done, p.total, p.current)
            };
            ui.add(egui::ProgressBar::new(frac).text(text).animate(true));
        }
        ui.add_space(4.0);
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if let Some(n) = &self.notice {
                let color = if n.error {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().text_color()
                };
                ui.label(RichText::new(&n.text).color(color));
            } else {
                ui.label(format!("remotelint {}", env!("CARGO_PKG_VERSION")));
            }
        });
    }

    fn central(&mut self, ui: &mut Ui) {
        let Some(result) = &self.result else {
            empty_state(ui, self.job.is_some());
            return;
        };
        let report = &result.report;
        ui.add_space(4.0);
        ui.label(RichText::new(summary(report)).size(16.0).strong());
        ui.add_space(4.0);
        let failures = report.parse_failures.len();
        let warnings = report.warnings.len();
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.tab,
                Tab::Findings,
                format!("Findings ({})", report.findings.len()),
            );
            let label = format!("Not analysed ({failures})");
            let text = if failures > 0 {
                RichText::new(label).color(ui.visuals().warn_fg_color)
            } else {
                RichText::new(label)
            };
            ui.selectable_value(&mut self.tab, Tab::NotAnalysed, text);
            if warnings > 0 {
                ui.selectable_value(
                    &mut self.tab,
                    Tab::Warnings,
                    RichText::new(format!("Warnings ({warnings})"))
                        .color(ui.visuals().warn_fg_color),
                );
            }
        });
        ui.separator();
        match self.tab {
            Tab::Findings => self.findings_tab(ui),
            Tab::NotAnalysed => not_analysed_tab(ui, result),
            Tab::Warnings => warnings_tab(ui, result),
        }
    }

    fn filter_bar(&mut self, ui: &mut Ui) {
        let Some(result) = &self.result else {
            return;
        };
        let counts = rule_counts(&result.report.findings);
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("Severity:");
            for level in [Level::Error, Level::Warning, Level::Note] {
                let mut on = self.filter.level_shown(level);
                if ui
                    .toggle_value(
                        &mut on,
                        RichText::new(level.as_str()).color(level_color(ui, level)),
                    )
                    .changed()
                {
                    self.filter.toggle_level(level);
                    changed = true;
                }
            }
            ui.separator();
            ui.label("Confidence:");
            for c in [
                remotelint::rules::Confidence::Low,
                remotelint::rules::Confidence::Medium,
                remotelint::rules::Confidence::High,
            ] {
                let selected = self.filter.min_confidence == c;
                if ui
                    .selectable_label(selected, format!("{}+", c.as_str()))
                    .on_hover_text("Show findings of at least this confidence")
                    .clicked()
                    && !selected
                {
                    self.filter.min_confidence = c;
                    changed = true;
                }
            }
            ui.separator();
            ui.label("Rules:");
            for rule in RULES {
                let n = counts.get(rule.id).copied().unwrap_or(0);
                let mut on = self.filter.rule_shown(rule.id);
                if ui
                    .toggle_value(&mut on, format!("{} ({n})", rule.id))
                    .on_hover_text(format!("{}: {}", rule.name, rule.short))
                    .changed()
                {
                    self.filter.toggle_rule(rule.id);
                    changed = true;
                }
            }
            ui.separator();
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.filter.search)
                    .hint_text("Search message, script, remote…")
                    .desired_width(220.0),
            );
            changed |= search.changed();
            if self.filter.is_active() && ui.button("Clear filters").clicked() {
                self.filter = Filter::default();
                changed = true;
            }
        });
        if changed {
            self.rows_dirty = true;
            self.refresh_rows();
        }
    }

    fn findings_tab(&mut self, ui: &mut Ui) {
        self.filter_bar(ui);
        ui.add_space(4.0);
        let Some(result) = &self.result else {
            return;
        };
        let findings = &result.report.findings;
        if findings.is_empty() {
            ui.add_space(20.0);
            ui.label(RichText::new("No findings.").size(18.0));
            let r = &result.report;
            if r.handlers == 0 && r.unresolved_handlers == 0 && r.parse_failures.is_empty() {
                ui.add(
                    egui::Label::new(
                        "No OnServerEvent or OnServerInvoke handler was found. Open the place file or folder that contains your server scripts; LocalScripts and client folders are skipped unless \"Include client scripts\" is on.",
                    )
                    .wrap(),
                );
            } else {
                ui.add(
                    egui::Label::new(format!(
                        "remotelint checked {} and saw nothing to report. It only reads handler code: it cannot see checks done in other modules it could not follow, or problems outside remotes.",
                        plural(r.handlers, "server handler")
                    ))
                    .wrap(),
                );
            }
            if !result.report.parse_failures.is_empty() {
                ui.label("Some files could not be analysed: see the \"Not analysed\" tab.");
            }
            return;
        }
        if self.rows.is_empty() {
            ui.label("No finding matches the filters.");
            return;
        }
        let mut clicked_sort = None;
        let mut clicked_row = None;
        let selected = self.selected;
        let sort = self.sort;
        let header = |ui: &mut Ui, title: &str, column: SortColumn| {
            let arrow = if sort.column == column {
                if sort.descending { " ⏷" } else { " ⏶" }
            } else {
                ""
            };
            ui.add(
                egui::Button::new(RichText::new(format!("{title}{arrow}")).strong()).frame(false),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .clicked()
        };
        TableBuilder::new(ui)
            .id_salt("findings")
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial(76.0).at_least(60.0))
            .column(Column::initial(82.0).at_least(60.0))
            .column(Column::initial(190.0).at_least(80.0))
            .column(Column::initial(280.0).at_least(80.0).clip(true))
            .column(Column::initial(48.0).at_least(40.0))
            .column(Column::remainder().at_least(120.0).clip(true))
            .header(24.0, |mut h| {
                h.col(|ui| {
                    if header(ui, "Severity", SortColumn::Severity) {
                        clicked_sort = Some(SortColumn::Severity);
                    }
                });
                h.col(|ui| {
                    ui.strong("Confidence");
                });
                h.col(|ui| {
                    if header(ui, "Rule", SortColumn::Rule) {
                        clicked_sort = Some(SortColumn::Rule);
                    }
                });
                h.col(|ui| {
                    if header(ui, "Script / instance", SortColumn::Location) {
                        clicked_sort = Some(SortColumn::Location);
                    }
                });
                h.col(|ui| {
                    if header(ui, "Line", SortColumn::Line) {
                        clicked_sort = Some(SortColumn::Line);
                    }
                });
                h.col(|ui| {
                    ui.strong("Message");
                });
            })
            .body(|body| {
                body.rows(22.0, self.rows.len(), |mut row| {
                    let Some(&i) = self.rows.get(row.index()) else {
                        return;
                    };
                    let Some(f) = findings.get(i) else {
                        return;
                    };
                    row.set_selected(selected == Some(i));
                    row.col(|ui| {
                        ui.label(RichText::new(f.level.as_str()).color(level_color(ui, f.level)));
                    });
                    row.col(|ui| {
                        ui.label(f.confidence.as_str());
                    });
                    row.col(|ui| {
                        ui.label(format!("{} {}", f.rule_id, f.rule_name));
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(location(f)).truncate().selectable(false));
                    });
                    row.col(|ui| {
                        ui.label(f.line.to_string());
                    });
                    row.col(|ui| {
                        ui.add(
                            egui::Label::new(f.message.as_str())
                                .truncate()
                                .selectable(false),
                        );
                    });
                    if row.response().clicked() {
                        clicked_row = Some(i);
                    }
                });
            });
        if let Some(c) = clicked_sort {
            self.sort.click(c);
            self.rows_dirty = true;
        }
        if let Some(i) = clicked_row {
            self.selected = Some(i);
        }
    }

    fn detail(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(result) = &self.result else {
            return;
        };
        let Some(i) = self.selected else {
            ui.add_space(20.0);
            ui.label("Select a finding to see the code, what the rule means and how to fix it.");
            return;
        };
        let Some(f) = result.report.findings.get(i) else {
            return;
        };
        if self.source.as_ref().is_none_or(|(j, _)| *j != i) {
            self.source = Some((i, source_of(f, &result.base, &result.sources)));
        }
        let source = self.source.as_ref().map(|(_, s)| s);
        let open = openable_source(f, &result.base);
        let mut open_error = None;
        egui::ScrollArea::vertical()
            .id_salt("detail")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                open_error = finding_detail(ui, ctx, f, source, open.as_deref());
            });
        if let Some(e) = open_error {
            self.notify(e, true);
        }
    }
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

fn level_color(ui: &Ui, level: Level) -> Color32 {
    let dark = ui.visuals().dark_mode;
    match level {
        Level::Error => ui.visuals().error_fg_color,
        Level::Warning => ui.visuals().warn_fg_color,
        Level::Note if dark => Color32::from_rgb(110, 190, 255),
        Level::Note => Color32::from_rgb(20, 100, 190),
    }
}

fn empty_state(ui: &mut Ui, busy: bool) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.25);
        if busy {
            ui.spinner();
            ui.label(RichText::new("Scanning…").size(20.0));
            return;
        }
        ui.label(RichText::new("Drop a place file or a Rojo project folder here").size(24.0));
        ui.add_space(8.0);
        ui.label(
            "Place and model files saved from Studio (.rbxl, .rbxlx, .rbxm, .rbxmx), Luau scripts (.luau, .lua), or a folder.",
        );
        ui.label("Or use \"Open file…\" / \"Open folder…\" above.");
        ui.add_space(16.0);
        ui.label(RichText::new("Getting started").strong());
        ui.label("1. In Studio: File > Save to File As… and save the game as a .rbxl file.");
        ui.label("2. Drop that file here. Nothing is uploaded and nothing runs inside your game.");
        ui.label("3. Click a finding to see the code, how to fix it, and how to hide it if it is wrong.");
        ui.add_space(16.0);
        ui.label(
            RichText::new(
                "remotelint finds RemoteEvent and RemoteFunction server handlers that trust what the client sends.",
            )
            .weak(),
        );
    });
}

fn not_analysed_tab(ui: &mut Ui, result: &ScanResult) {
    let failures = &result.report.parse_failures;
    if failures.is_empty() {
        ui.label("Every file was analysed.");
        return;
    }
    ui.label(
        "These files or scripts could not be parsed or read, so remotelint did not check them. Fix the syntax error (or report a parser problem) and scan again.",
    );
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .id_salt("failures")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("failures_grid")
                .striped(true)
                .num_columns(2)
                .show(ui, |ui| {
                    for p in failures {
                        ui.label(
                            RichText::new(remotelint::output::located(
                                &p.path,
                                p.instance.as_deref(),
                            ))
                            .monospace(),
                        );
                        ui.add(egui::Label::new(p.message.as_str()).wrap());
                        ui.end_row();
                    }
                });
        });
}

fn warnings_tab(ui: &mut Ui, result: &ScanResult) {
    for w in &result.report.warnings {
        ui.add(egui::Label::new(format!("⚠ {w}")).wrap());
    }
}

fn finding_detail(
    ui: &mut Ui,
    ctx: &egui::Context,
    f: &Finding,
    source: Option<&Result<String, String>>,
    open: Option<&Path>,
) -> Option<String> {
    let mut open_error = None;
    let rule = find_rule(&f.rule_id);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(f.level.as_str())
                .size(18.0)
                .strong()
                .color(level_color(ui, f.level)),
        );
        ui.label(
            RichText::new(format!("{} {}", f.rule_id, f.rule_name))
                .size(18.0)
                .strong(),
        );
    });
    ui.add(egui::Label::new(RichText::new(&f.message).size(15.0)).wrap());
    ui.add_space(6.0);
    egui::Grid::new("finding_facts")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("File");
            ui.label(RichText::new(&f.path).monospace());
            ui.end_row();
            if let Some(inst) = &f.instance {
                ui.label("Instance");
                ui.label(RichText::new(inst).monospace());
                ui.end_row();
            }
            ui.label("Line");
            ui.label(format!("{}, column {}", f.line, f.column));
            ui.end_row();
            ui.label("Confidence");
            ui.label(f.confidence.as_str())
                .on_hover_text("high: no relevant check anywhere; medium: a check exists but does not protect this use; low: small impact or indirect");
            ui.end_row();
            if let Some(remote) = &f.remote {
                ui.label("Remote");
                ui.label(RichText::new(remote).monospace());
                ui.end_row();
            }
            if let Some(param) = &f.param {
                ui.label("Client argument");
                ui.label(RichText::new(param).monospace());
                ui.end_row();
            }
        });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui
            .button("Copy")
            .on_hover_text("Copy this finding as text")
            .clicked()
        {
            ctx.copy_text(finding_text(f));
        }
        if let Some(path) = open
            && ui
                .button("Open file")
                .on_hover_text("Open the script in the program your system uses for .luau files")
                .clicked()
            && let Err(e) = open_in_default_app(path)
        {
            open_error = Some(e);
        }
        if let Some(rule) = rule {
            ui.hyperlink_to("Rule page online", rule.help_uri());
        }
    });
    ui.separator();
    ui.strong("Code");
    match source {
        Some(Ok(src)) => {
            let lines = snippet(src, f.line, SNIPPET_CONTEXT);
            if lines.is_empty() {
                ui.label("The line is not in the current file (was it changed after the scan?).");
            } else {
                let hl = if ui.visuals().dark_mode {
                    Color32::from_rgba_unmultiplied(255, 200, 0, 40)
                } else {
                    Color32::from_rgba_unmultiplied(255, 200, 0, 90)
                };
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("snippet")
                        .show(ui, |ui| {
                            egui::Grid::new("snippet_grid")
                                .num_columns(2)
                                .spacing(vec2(10.0, 0.0))
                                .show(ui, |ui| {
                                    for (n, text) in &lines {
                                        let num = RichText::new(n.to_string()).monospace().weak();
                                        let mut code = RichText::new(text.as_str()).monospace();
                                        if *n == f.line {
                                            code = code.background_color(hl).strong();
                                        }
                                        ui.label(num);
                                        ui.label(code);
                                        ui.end_row();
                                    }
                                });
                        });
                });
            }
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).weak());
        }
        None => {}
    }
    let Some(rule) = rule else {
        return open_error;
    };
    ui.add_space(6.0);
    ui.strong("How to fix");
    ui.add(egui::Label::new(rule.fix).wrap());
    ui.add_space(6.0);
    ui.strong("Not a real problem here?");
    ui.horizontal_wrapped(|ui| {
        let comment = ignore_comment(f);
        ui.label(RichText::new(&comment).monospace());
        if ui
            .button("Copy ignore comment")
            .on_hover_text("Copy the comment that hides this rule on this line")
            .clicked()
        {
            ctx.copy_text(comment);
        }
    });
    ui.add(egui::Label::new(RichText::new(ignore_hint(f)).weak()).wrap());
    ui.add_space(6.0);
    egui::CollapsingHeader::new("Rule explanation (remotelint --explain)")
        .default_open(true)
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(rule.explain()).monospace()).wrap());
        });
    open_error
}

/// Open a file with the program the system associates with it.
fn open_in_default_app(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    let mut cmd = {
        // `explorer <file>` opens the file with its associated program (and
        // asks for one if there is none) without a console window.
        let mut c = std::process::Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("cannot open {}: {e}", path.display()))
}

/// Darken the window and show a hint while files are dragged over it.
fn drop_overlay(ctx: &egui::Context) {
    let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
    if !hovering {
        return;
    }
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("drop_overlay")));
    let rect = ctx.content_rect();
    painter.rect_filled(rect, 0.0, Color32::from_black_alpha(170));
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "Drop to scan",
        egui::FontId::proportional(32.0),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_frames(app: &mut RemotelintApp, ctx: &egui::Context, n: usize) {
        for _ in 0..n {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1280.0, 800.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.draw(ui));
            // No renderer: drop the font texture uploads.
            out.textures_delta.clear();
        }
    }

    /// Headless smoke test: the whole window is laid out without a GPU, for
    /// the empty state, a running scan and a finished scan with a selected
    /// finding (code snippet, fix and rule text).
    #[test]
    fn headless_frames() {
        let ctx = egui::Context::default();
        let mut app = RemotelintApp::new(Settings::default(), Decoder::InProcess);
        run_frames(&mut app, &ctx, 2);
        assert!(app.result.is_none());

        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/rojo-game");
        app.open(&ctx, target.clone());
        assert_eq!(
            app.settings.recent.first().map(PathBuf::from),
            Some(std::path::absolute(&target).unwrap())
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        while app.job.is_some() && Instant::now() < deadline {
            run_frames(&mut app, &ctx, 1);
            std::thread::sleep(Duration::from_millis(10));
        }
        let n = app
            .result
            .as_ref()
            .expect("scan finished")
            .report
            .findings
            .len();
        assert!(n > 0);
        assert_eq!(app.rows.len(), n);

        app.selected = app.rows.first().copied();
        run_frames(&mut app, &ctx, 2);
        assert!(matches!(app.source, Some((_, Ok(_)))));

        app.filter.toggle_level(Level::Warning);
        app.filter.toggle_level(Level::Note);
        app.filter.toggle_level(Level::Error);
        app.rows_dirty = true;
        run_frames(&mut app, &ctx, 1);
        assert!(app.rows.is_empty());
        assert!(app.selected.is_none());

        app.tab = Tab::NotAnalysed;
        run_frames(&mut app, &ctx, 1);
    }

    fn wait_for_scan(app: &mut RemotelintApp, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while app.job.is_some() && Instant::now() < deadline {
            run_frames(app, ctx, 1);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.job.is_none(), "scan did not end");
    }

    /// Opening a folder whose remotelint.toml is broken must not show the
    /// previous result under the new folder's name.
    #[test]
    fn a_target_that_cannot_be_scanned_keeps_the_previous_one() {
        let ctx = egui::Context::default();
        let mut app = RemotelintApp::new(Settings::default(), Decoder::InProcess);
        let good = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/rojo-game");
        let good = std::path::absolute(good).unwrap();
        app.open(&ctx, good.clone());
        wait_for_scan(&mut app, &ctx);
        assert!(app.result.is_some());

        let bad = std::env::temp_dir().join(format!("rlgui-badcfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&bad);
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("remotelint.toml"), "this is not toml").unwrap();
        app.open(&ctx, bad.clone());
        assert!(app.job.is_none());
        assert!(app.notice.as_ref().is_some_and(|n| n.error));
        assert_eq!(app.target.as_ref(), Some(&good));
        assert_eq!(app.result.as_ref().map(|r| &r.target), Some(&good));
        assert_eq!(app.settings.recent, [good.to_string_lossy()]);
        let _ = std::fs::remove_dir_all(&bad);
    }

    /// The checkbox changed while a scan ran: the finished result is
    /// replaced by a scan with the new setting.
    #[test]
    fn include_client_changed_during_a_scan_rescans() {
        let ctx = egui::Context::default();
        let mut app = RemotelintApp::new(Settings::default(), Decoder::InProcess);
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/rojo-game");
        app.open(&ctx, target);
        assert!(app.job.is_some());
        app.settings.include_client = true;
        wait_for_scan(&mut app, &ctx);
        let r = app.result.as_ref().expect("scan finished");
        assert!(r.include_client);
        assert!(r.report.files_skipped_client == 0);
    }

    #[test]
    fn unsupported_files_are_refused() {
        let ctx = egui::Context::default();
        let mut app = RemotelintApp::new(Settings::default(), Decoder::InProcess);
        let readme = Path::new(env!("CARGO_MANIFEST_DIR")).join("../README.md");
        app.open(&ctx, readme);
        assert!(app.job.is_none());
        assert!(app.notice.as_ref().is_some_and(|n| n.error));
        assert!(app.settings.recent.is_empty());
    }
}
