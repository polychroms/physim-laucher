use crate::catalog::{
    compare_versions, format_bytes, format_relative_age, format_release_date, AppId, AppMeta,
};
use crate::installer::{
    detect_app, install_release, launch_app, open_url_or_folder, uninstall_app, DetectedInstall,
};
use crate::release::{download_and_verify, fetch_latest_release, ReleaseInfo};
use crate::state::{
    default_install_dir, home_dir, load_state, now_epoch_secs, save_state, FilterTab,
    InstallKind, InstallRecord, LauncherState, SortOrder, ThemeMode, ViewMode,
};
use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, FontFamily, FontId, Frame, Layout, Margin,
    Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

#[derive(Clone, Debug)]
enum AppPhase {
    Idle,
    Checking,
    Downloading { downloaded: u64, total: u64 },
    Installing,
    Error(String),
}

enum WorkerEvent {
    CheckFinished {
        id: AppId,
        result: Result<ReleaseInfo, String>,
    },
    DownloadProgress {
        id: AppId,
        downloaded: u64,
        total: u64,
    },
    InstallFinished {
        id: AppId,
        release: ReleaseInfo,
        result: Result<InstallRecord, String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppStatus {
    UpToDate,
    UpdateAvailable,
    NotInstalled,
    Downloading,
    Installing,
    Error,
}

struct AppRuntime {
    meta: &'static AppMeta,
    installed: Option<DetectedInstall>,
    release: Option<ReleaseInfo>,
    phase: AppPhase,
    cancel: Option<Arc<AtomicBool>>,
    icon: Option<TextureHandle>,
}

impl AppRuntime {
    fn status(&self) -> AppStatus {
        match self.phase {
            AppPhase::Downloading { .. } => AppStatus::Downloading,
            AppPhase::Installing => AppStatus::Installing,
            AppPhase::Error(_) => AppStatus::Error,
            AppPhase::Idle | AppPhase::Checking => match (&self.installed, &self.release) {
                (None, _) => AppStatus::NotInstalled,
                (Some(inst), Some(rel))
                    if compare_versions(&rel.version, &inst.version) == Ordering::Greater =>
                {
                    AppStatus::UpdateAvailable
                }
                (Some(_), _) => AppStatus::UpToDate,
            },
        }
    }

    fn has_update(&self) -> bool {
        matches!(self.status(), AppStatus::UpdateAvailable)
    }

    fn is_busy(&self) -> bool {
        matches!(
            self.phase,
            AppPhase::Checking | AppPhase::Downloading { .. } | AppPhase::Installing
        )
    }
}

struct Palette {
    dark: bool,
    bg: Color32,
    surface: Color32,
    card: Color32,
    card_hover: Color32,
    border: Color32,
    border_strong: Color32,
    text: Color32,
    muted: Color32,
    primary_bg: Color32,
    primary_fg: Color32,
    badge_green: Color32,
    badge_amber: Color32,
    badge_blue: Color32,
    badge_indigo: Color32,
    badge_red: Color32,
}

impl Palette {
    fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                dark: true,
                bg: Color32::from_rgb(11, 12, 14),
                surface: Color32::from_rgb(16, 18, 22),
                card: Color32::from_rgb(20, 23, 28),
                card_hover: Color32::from_rgb(24, 28, 34),
                border: Color32::from_rgb(38, 42, 51),
                border_strong: Color32::from_rgb(66, 73, 87),
                text: Color32::from_rgb(243, 244, 246),
                muted: Color32::from_rgb(142, 149, 162),
                primary_bg: Color32::from_rgb(243, 244, 246),
                primary_fg: Color32::from_rgb(11, 12, 14),
                badge_green: Color32::from_rgb(52, 211, 153),
                badge_amber: Color32::from_rgb(251, 191, 36),
                badge_blue: Color32::from_rgb(56, 189, 248),
                badge_indigo: Color32::from_rgb(129, 140, 248),
                badge_red: Color32::from_rgb(248, 113, 113),
            }
        } else {
            Self {
                dark: false,
                bg: Color32::from_rgb(246, 245, 241),
                surface: Color32::from_rgb(237, 235, 229),
                card: Color32::from_rgb(255, 255, 255),
                card_hover: Color32::from_rgb(250, 249, 247),
                border: Color32::from_rgb(214, 211, 203),
                border_strong: Color32::from_rgb(175, 171, 161),
                text: Color32::from_rgb(20, 21, 23),
                muted: Color32::from_rgb(102, 107, 117),
                primary_bg: Color32::from_rgb(20, 21, 23),
                primary_fg: Color32::from_rgb(255, 255, 255),
                badge_green: Color32::from_rgb(21, 128, 61),
                badge_amber: Color32::from_rgb(180, 83, 9),
                badge_blue: Color32::from_rgb(3, 105, 161),
                badge_indigo: Color32::from_rgb(79, 70, 229),
                badge_red: Color32::from_rgb(185, 28, 28),
            }
        }
    }
}

pub struct LauncherApp {
    state: LauncherState,
    apps: HashMap<AppId, AppRuntime>,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
    filter: FilterTab,
    search: String,
    details_app: Option<AppId>,
    show_settings: bool,
    install_dir_input: String,
    banner_message: Option<(String, bool)>,
    initial_check_triggered: bool,
}

impl LauncherApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut state = load_state();
        let mut apps = HashMap::new();
        for id in AppId::ALL {
            let meta = id.meta();
            let installed = detect_app(meta, &mut state);
            let icon = load_png_texture(&cc.egui_ctx, meta.slug, meta.icon_png);
            apps.insert(
                id,
                AppRuntime {
                    meta,
                    installed,
                    release: None,
                    phase: AppPhase::Idle,
                    cancel: None,
                    icon,
                },
            );
        }
        let _ = save_state(&state);
        let install_dir_input = state.settings.install_dir.to_string_lossy().into_owned();
        let (tx, rx) = mpsc::channel();

        Self {
            state,
            apps,
            tx,
            rx,
            filter: FilterTab::All,
            search: String::new(),
            details_app: None,
            show_settings: false,
            install_dir_input,
            banner_message: None,
            initial_check_triggered: false,
        }
    }

    fn resolve_dark_mode(&self, ctx: &egui::Context) -> bool {
        match self.state.settings.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => ctx.style().visuals.dark_mode,
        }
    }

    fn persist_state(&mut self) {
        if let Err(e) = save_state(&self.state) {
            self.banner_message = Some((e, true));
        }
    }

    fn rescan_apps(&mut self) {
        for id in AppId::ALL {
            let meta = id.meta();
            let detected = detect_app(meta, &mut self.state);
            if let Some(app) = self.apps.get_mut(&id) {
                app.installed = detected;
            }
        }
        self.persist_state();
    }

    fn spawn_check_app(&mut self, id: AppId, ctx: &egui::Context) {
        let Some(app) = self.apps.get_mut(&id) else {
            return;
        };
        if app.is_busy() {
            return;
        }
        app.phase = AppPhase::Checking;
        let prefer_appimage = app
            .installed
            .as_ref()
            .is_some_and(|i| i.kind == InstallKind::AppImage);
        let meta = app.meta;
        let tx = self.tx.clone();
        let repaint_ctx = ctx.clone();

        std::thread::spawn(move || {
            let result = fetch_latest_release(meta, prefer_appimage);
            let _ = tx.send(WorkerEvent::CheckFinished { id, result });
            repaint_ctx.request_repaint();
        });
    }

    fn spawn_check_all(&mut self, ctx: &egui::Context) {
        for id in AppId::ALL {
            self.spawn_check_app(id, ctx);
        }
    }

    fn spawn_install_or_update(&mut self, id: AppId, ctx: &egui::Context) {
        let Some(app) = self.apps.get_mut(&id) else {
            return;
        };
        if app.is_busy() {
            return;
        }
        let Some(release) = app.release.clone() else {
            self.spawn_check_app(id, ctx);
            return;
        };

        let cancel = Arc::new(AtomicBool::new(false));
        app.cancel = Some(Arc::clone(&cancel));
        app.phase = AppPhase::Downloading {
            downloaded: 0,
            total: release.asset_size,
        };

        let meta = app.meta;
        let existing = app.installed.clone();
        let settings = self.state.settings.clone();
        let tx = self.tx.clone();
        let repaint_ctx = ctx.clone();

        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress_ctx = repaint_ctx.clone();
            let dl_res = download_and_verify(&release, &cancel, |downloaded, total| {
                let _ = progress_tx.send(WorkerEvent::DownloadProgress {
                    id,
                    downloaded,
                    total,
                });
                progress_ctx.request_repaint();
            });

            let result = match dl_res {
                Ok(bytes) => install_release(meta, &release, &bytes, existing.as_ref(), &settings),
                Err(e) => Err(e),
            };
            let _ = tx.send(WorkerEvent::InstallFinished {
                id,
                release,
                result,
            });
            repaint_ctx.request_repaint();
        });
    }

    fn cancel_download(&mut self, id: AppId) {
        if let Some(app) = self.apps.get_mut(&id) {
            if let Some(flag) = &app.cancel {
                flag.store(true, AtomicOrdering::Relaxed);
            }
        }
    }

    fn update_all(&mut self, ctx: &egui::Context) {
        let targets: Vec<AppId> = AppId::ALL
            .into_iter()
            .filter(|id| self.apps.get(id).is_some_and(AppRuntime::has_update))
            .collect();
        for id in targets {
            self.spawn_install_or_update(id, ctx);
        }
    }

    fn launch(&mut self, id: AppId, extra_args: &[&str]) {
        let Some(app) = self.apps.get(&id) else {
            return;
        };
        let Some(inst) = &app.installed else {
            return;
        };
        match launch_app(&inst.path, extra_args) {
            Ok(()) => {
                self.banner_message = Some((format!("Launched {}", app.meta.full_name), false));
            }
            Err(e) => {
                self.banner_message = Some((e, true));
            }
        }
    }

    fn uninstall(&mut self, id: AppId) {
        let meta = id.meta();
        let existing = self.apps.get(&id).and_then(|a| a.installed.clone());
        let record = self.state.installed.get(meta.slug).cloned();
        match uninstall_app(meta, existing.as_ref(), record.as_ref()) {
            Ok(()) => {
                self.state.installed.remove(meta.slug);
                self.rescan_apps();
                if let Some(app) = self.apps.get_mut(&id) {
                    app.phase = AppPhase::Idle;
                }
                self.banner_message = Some((format!("Uninstalled {}", meta.full_name), false));
            }
            Err(e) => {
                self.banner_message = Some((e, true));
            }
        }
    }

    fn poll_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::CheckFinished { id, result } => {
                    if let Some(app) = self.apps.get_mut(&id) {
                        match result {
                            Ok(rel) => {
                                app.release = Some(rel);
                                app.phase = AppPhase::Idle;
                                self.state.last_check_epoch = Some(now_epoch_secs());
                                self.persist_state();
                            }
                            Err(e) => {
                                app.phase = AppPhase::Error(e);
                            }
                        }
                    }
                }
                WorkerEvent::DownloadProgress {
                    id,
                    downloaded,
                    total,
                } => {
                    if let Some(app) = self.apps.get_mut(&id) {
                        if downloaded >= total && total > 0 {
                            app.phase = AppPhase::Installing;
                        } else {
                            app.phase = AppPhase::Downloading { downloaded, total };
                        }
                    }
                }
                WorkerEvent::InstallFinished {
                    id,
                    release,
                    result,
                } => {
                    let mut installed_name: Option<&'static str> = None;
                    if let Some(app) = self.apps.get_mut(&id) {
                        app.cancel = None;
                        match result {
                            Ok(record) => {
                                self.state
                                    .installed
                                    .insert(id.slug().to_string(), record);
                                app.phase = AppPhase::Idle;
                                app.release = Some(release);
                                installed_name = Some(app.meta.full_name);
                            }
                            Err(e) => {
                                if e == "Download cancelled" {
                                    app.phase = AppPhase::Idle;
                                } else {
                                    app.phase = AppPhase::Error(e);
                                }
                            }
                        }
                    }
                    if let Some(name) = installed_name {
                        self.rescan_apps();
                        self.banner_message = Some((format!("{} is ready", name), false));
                    }
                }
            }
        }
    }

    fn visible_app_ids(&self) -> Vec<AppId> {
        let query = self.search.trim().to_ascii_lowercase();
        let mut ids: Vec<AppId> = AppId::ALL
            .into_iter()
            .filter(|id| {
                let Some(app) = self.apps.get(id) else {
                    return false;
                };
                let matches_filter = match self.filter {
                    FilterTab::All => true,
                    FilterTab::Installed => app.installed.is_some(),
                    FilterTab::Updates => app.has_update(),
                    FilterTab::NotInstalled => app.installed.is_none(),
                };
                if !matches_filter {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                app.meta.full_name.to_ascii_lowercase().contains(&query)
                    || app.meta.slug.contains(&query)
                    || app.meta.tagline.to_ascii_lowercase().contains(&query)
                    || app.meta.subtitle.to_ascii_lowercase().contains(&query)
            })
            .collect();

        ids.sort_by(|a, b| {
            let (Some(aa), Some(bb)) = (self.apps.get(a), self.apps.get(b)) else {
                return Ordering::Equal;
            };
            match self.state.settings.sort {
                SortOrder::Suite => aa.meta.index_label.cmp(bb.meta.index_label),
                SortOrder::Name => aa.meta.full_name.cmp(bb.meta.full_name),
                SortOrder::Status => status_rank(aa.status()).cmp(&status_rank(bb.status())),
                SortOrder::ReleaseDate => {
                    let da = aa.release.as_ref().map_or("", |r| r.published_at.as_str());
                    let db = bb.release.as_ref().map_or("", |r| r.published_at.as_str());
                    db.cmp(da)
                }
            }
        });
        ids
    }

    fn render_top_bar(&mut self, ctx: &egui::Context, pal: &Palette) {
        egui::TopBottomPanel::top("top_header")
            .frame(
                Frame::new()
                    .fill(pal.surface)
                    .inner_margin(Margin::symmetric(18, 11))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("PHYSIM")
                            .size(16.0)
                            .strong()
                            .color(pal.text),
                    );
                    ui.add_space(6.0);
                    Frame::new()
                        .fill(pal.primary_bg)
                        .corner_radius(CornerRadius::same(2))
                        .inner_margin(Margin::symmetric(7, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("LAUNCHER")
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .strong()
                                    .color(pal.primary_fg),
                            );
                        });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("PHYSICS SIMULATOR SUITE")
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(pal.muted),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let settings_btn = ui.add(
                            egui::Button::new(
                                RichText::new("SETTINGS")
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(if self.show_settings {
                                        pal.primary_fg
                                    } else {
                                        pal.text
                                    }),
                            )
                            .fill(if self.show_settings {
                                pal.primary_bg
                            } else {
                                pal.card
                            })
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(2)),
                        );
                        if settings_btn.clicked() {
                            self.show_settings = !self.show_settings;
                        }

                        let any_checking = self
                            .apps
                            .values()
                            .any(|a| matches!(a.phase, AppPhase::Checking));
                        let refresh_label = if any_checking { "CHECKING..." } else { "REFRESH" };
                        let refresh_btn = ui.add_enabled(
                            !any_checking,
                            egui::Button::new(
                                RichText::new(refresh_label)
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(pal.text),
                            )
                            .fill(pal.card)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(2)),
                        );
                        if refresh_btn.clicked() {
                            self.rescan_apps();
                            self.spawn_check_all(ctx);
                        }

                        ui.add_space(6.0);
                        Frame::new()
                            .fill(pal.card)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(2))
                            .inner_margin(Margin::symmetric(3, 2))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for (mode, label) in
                                    [(ViewMode::Table, "TABLE"), (ViewMode::Grid, "GRID")]
                                {
                                    let active = self.state.settings.view == mode;
                                    let btn = ui.add(
                                        egui::Button::new(
                                            RichText::new(label)
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .strong()
                                                .color(if active {
                                                    pal.primary_fg
                                                } else {
                                                    pal.muted
                                                }),
                                        )
                                        .fill(if active {
                                            pal.primary_bg
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(1)),
                                    );
                                    if btn.clicked() && !active {
                                        self.state.settings.view = mode;
                                        self.persist_state();
                                    }
                                }
                            });
                    });
                });
            });
    }

    fn render_footer(&mut self, ctx: &egui::Context, pal: &Palette) {
        egui::TopBottomPanel::bottom("bottom_footer")
            .frame(
                Frame::new()
                    .fill(pal.surface)
                    .inner_margin(Margin::symmetric(18, 8))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let any_checking = self
                        .apps
                        .values()
                        .any(|a| matches!(a.phase, AppPhase::Checking));
                    let check_str = if any_checking {
                        "CHECKING RELEASES...".to_string()
                    } else if let Some(ts) = self.state.last_check_epoch {
                        format!("CHECKED {}", format_relative_age(now_epoch_secs(), ts))
                    } else {
                        "NOT CHECKED YET".to_string()
                    };
                    ui.label(
                        RichText::new(check_str)
                            .font(FontId::new(10.0, FontFamily::Monospace))
                            .color(pal.muted),
                    );

                    if let Some((msg, is_err)) = &self.banner_message {
                        ui.label(
                            RichText::new("·")
                                .font(FontId::new(10.0, FontFamily::Monospace))
                                .color(pal.muted),
                        );
                        ui.label(
                            RichText::new(msg.as_str())
                                .font(FontId::new(10.0, FontFamily::Monospace))
                                .color(if *is_err {
                                    pal.badge_red
                                } else {
                                    pal.badge_green
                                }),
                        );
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let os = std::env::consts::OS.to_ascii_uppercase();
                        let arch = std::env::consts::ARCH.to_ascii_uppercase();
                        let dir = shorten_home(&self.state.settings.install_dir);
                        ui.label(
                            RichText::new(format!("{} {} · {}", os, arch, dir))
                                .font(FontId::new(10.0, FontFamily::Monospace))
                                .color(pal.muted),
                        );
                    });
                });
            });
    }

    fn render_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        let total = AppId::ALL.len();
        let installed_cnt = self.apps.values().filter(|a| a.installed.is_some()).count();
        let updates_cnt = self.apps.values().filter(|a| a.has_update()).count();
        let missing_cnt = total.saturating_sub(installed_cnt);

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (tab, label, count) in [
                (FilterTab::All, "ALL", total),
                (FilterTab::Installed, "INSTALLED", installed_cnt),
                (FilterTab::Updates, "UPDATES", updates_cnt),
                (FilterTab::NotInstalled, "NOT INSTALLED", missing_cnt),
            ] {
                let active = self.filter == tab;
                let text = format!("{} {}", label, count);
                let btn = ui.add(
                    egui::Button::new(
                        RichText::new(text)
                            .font(FontId::new(10.5, FontFamily::Monospace))
                            .strong()
                            .color(if active { pal.primary_fg } else { pal.muted }),
                    )
                    .fill(if active { pal.primary_bg } else { pal.card })
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(2))
                    .min_size(Vec2::new(0.0, 28.0)),
                );
                if btn.clicked() {
                    self.filter = tab;
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if updates_cnt > 0 {
                    let btn = ui.add(
                        egui::Button::new(
                            RichText::new(format!("UPDATE ALL ({})", updates_cnt))
                                .font(FontId::new(10.5, FontFamily::Monospace))
                                .strong()
                                .color(pal.primary_fg),
                        )
                        .fill(pal.primary_bg)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(2))
                        .min_size(Vec2::new(0.0, 28.0)),
                    );
                    if btn.clicked() {
                        self.update_all(ctx);
                    }
                }

                let search_edit = egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search apps")
                    .desired_width(170.0)
                    .margin(Margin::symmetric(8, 5));
                ui.add_sized([170.0, 28.0], search_edit);

                if self.state.settings.view == ViewMode::Grid {
                    let sort_label = match self.state.settings.sort {
                        SortOrder::Suite => "Suite order",
                        SortOrder::Name => "Name",
                        SortOrder::Status => "Status",
                        SortOrder::ReleaseDate => "Release date",
                    };
                    egui::ComboBox::from_id_salt("sort_combo")
                        .selected_text(sort_label)
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for (ord, name) in [
                                (SortOrder::Suite, "Suite order"),
                                (SortOrder::Name, "Name"),
                                (SortOrder::Status, "Status"),
                                (SortOrder::ReleaseDate, "Release date"),
                            ] {
                                if ui
                                    .selectable_value(&mut self.state.settings.sort, ord, name)
                                    .clicked()
                                {
                                    self.persist_state();
                                }
                            }
                        });
                    ui.label(
                        RichText::new("SORT")
                            .font(FontId::new(10.0, FontFamily::Monospace))
                            .color(pal.muted),
                    );
                }
            });
        });
    }

    fn render_grid(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette, ids: &[AppId]) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("01 / SIMULATION APPS")
                    .font(FontId::new(11.0, FontFamily::Monospace))
                    .color(pal.muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{} APPS", ids.len()))
                        .font(FontId::new(11.0, FontFamily::Monospace))
                        .color(pal.muted),
                );
            });
        });
        ui.add_space(10.0);

        if ids.is_empty() {
            Frame::new()
                .fill(pal.card)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("No matching simulators.")
                                .size(14.0)
                                .color(pal.muted),
                        );
                    });
                });
            return;
        }

        let avail = ui.available_width();
        let cols = if avail >= 740.0 { 2 } else { 1 };
        let gap = 12.0;
        let card_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;

        for chunk in ids.chunks(cols) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &id in chunk {
                    ui.allocate_ui_with_layout(
                        Vec2::new(card_w, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            self.render_app_card(ui, ctx, pal, id, card_w);
                        },
                    );
                }
            });
            ui.add_space(gap);
        }
    }

    fn render_app_card(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
        id: AppId,
        width: f32,
    ) {
        let Some(app) = self.apps.get(&id) else {
            return;
        };
        let meta = app.meta;
        let accent = Color32::from_rgb(meta.accent_rgb[0], meta.accent_rgb[1], meta.accent_rgb[2]);
        let status = app.status();
        let installed = app.installed.clone();
        let release = app.release.clone();
        let phase = app.phase.clone();
        let icon = app.icon.clone();

        let mut action: Option<CardAction> = None;

        Frame::new()
            .fill(pal.card)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.set_width((width - 36.0).max(200.0));

                // Top meta strip: index badge + repo links
                ui.horizontal(|ui| {
                    Frame::new()
                        .fill(accent)
                        .corner_radius(CornerRadius::same(2))
                        .inner_margin(Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(meta.index_label)
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .strong()
                                    .color(Color32::from_rgb(10, 12, 16)),
                            );
                        });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(
                                RichText::new("GITHUB ↗")
                                    .font(FontId::new(10.0, FontFamily::Monospace))
                                    .color(pal.muted),
                            ).frame(false))
                            .clicked()
                        {
                            open_url_or_folder(meta.github_url);
                        }
                        if !meta.gitlab_url.is_empty()
                            && ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("GITLAB ↗")
                                            .font(FontId::new(10.0, FontFamily::Monospace))
                                            .color(pal.muted),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                        {
                            open_url_or_folder(meta.gitlab_url);
                        }
                    });
                });

                ui.add_space(14.0);

                // Icon + Title + Taglines
                ui.horizontal(|ui| {
                    if let Some(tex) = &icon {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(8),
                            Color32::from_rgb(12, 14, 18),
                        );
                        ui.painter().image(
                            tex.id(),
                            rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let title_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(meta.title_prefix)
                                        .size(20.0)
                                        .strong()
                                        .color(pal.text),
                                )
                                .frame(false),
                            );
                            let accent_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(meta.title_accent)
                                        .size(20.0)
                                        .strong()
                                        .color(accent),
                                )
                                .frame(false),
                            );
                            if title_btn.clicked() || accent_btn.clicked() {
                                action = Some(CardAction::OpenDetails);
                            }
                        });
                        ui.label(RichText::new(meta.tagline).size(12.5).color(pal.text));
                        ui.label(RichText::new(meta.subtitle).size(11.5).color(pal.muted));
                    });
                });

                ui.add_space(16.0);

                // Status badge
                render_status_badge(ui, pal, status);
                ui.add_space(8.0);

                // Version + release date line
                let version_line =
                    format_version_summary(installed.as_ref(), release.as_ref(), &phase);
                ui.label(RichText::new(version_line).size(12.0).color(pal.muted));

                ui.add_space(14.0);

                // Progress bar or action buttons
                match &phase {
                    AppPhase::Downloading { downloaded, total } => {
                        let frac = if *total > 0 {
                            (*downloaded as f32 / *total as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let pct = (frac * 100.0).round() as u32;
                        let dl_str = if *total > 0 {
                            format!(
                                "Downloading {} of {} · {}%",
                                format_bytes(*downloaded),
                                format_bytes(*total),
                                pct
                            )
                        } else {
                            format!("Downloading {}...", format_bytes(*downloaded))
                        };
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - 42.0).max(120.0));
                                ui.label(RichText::new(dl_str).size(11.5).color(pal.muted));
                                ui.add_space(6.0);
                                let (bar_rect, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 5.0),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    bar_rect,
                                    CornerRadius::same(1),
                                    pal.border,
                                );
                                let fill_rect = Rect::from_min_size(
                                    bar_rect.min,
                                    Vec2::new(bar_rect.width() * frac, bar_rect.height()),
                                );
                                ui.painter().rect_filled(fill_rect, CornerRadius::same(1), accent);
                            });
                            if ui
                                .add_sized(
                                    [32.0, 32.0],
                                    egui::Button::new(RichText::new("✕").color(pal.text))
                                        .fill(pal.card_hover)
                                        .stroke(Stroke::new(1.0_f32, pal.border))
                                        .corner_radius(CornerRadius::same(2)),
                                )
                                .clicked()
                            {
                                action = Some(CardAction::Cancel);
                            }
                        });
                    }
                    AppPhase::Installing => {
                        ui.add_sized(
                            [ui.available_width(), 34.0],
                            egui::Button::new(
                                RichText::new("INSTALLING...")
                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                    .color(pal.muted),
                            )
                            .fill(pal.card_hover)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(2)),
                        );
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            let has_2d =
                                id == AppId::LiquidRust && installed.is_some() && !matches!(status, AppStatus::UpdateAvailable);
                            let extra_w = if has_2d { 88.0 } else { 40.0 };
                            let main_w = (ui.available_width() - extra_w).max(110.0);

                            match status {
                                AppStatus::NotInstalled => {
                                    let lbl = if matches!(phase, AppPhase::Checking) {
                                        "CHECKING..."
                                    } else {
                                        "INSTALL"
                                    };
                                    if ui
                                        .add_sized(
                                            [main_w, 34.0],
                                            egui::Button::new(
                                                RichText::new(lbl)
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .strong()
                                                    .color(pal.primary_fg),
                                            )
                                            .fill(pal.primary_bg)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(2)),
                                        )
                                        .clicked()
                                    {
                                        action = Some(CardAction::InstallOrUpdate);
                                    }
                                }
                                AppStatus::UpdateAvailable => {
                                    let ver = release
                                        .as_ref()
                                        .map_or("LATEST", |r| r.version.as_str());
                                    if ui
                                        .add_sized(
                                            [main_w, 34.0],
                                            egui::Button::new(
                                                RichText::new(format!("UPDATE TO {}", ver))
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .strong()
                                                    .color(pal.primary_fg),
                                            )
                                            .fill(pal.primary_bg)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(2)),
                                        )
                                        .clicked()
                                    {
                                        action = Some(CardAction::InstallOrUpdate);
                                    }
                                }
                                AppStatus::Error if installed.is_none() => {
                                    if ui
                                        .add_sized(
                                            [main_w, 34.0],
                                            egui::Button::new(
                                                RichText::new("RETRY")
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .strong()
                                                    .color(pal.primary_fg),
                                            )
                                            .fill(pal.primary_bg)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(2)),
                                        )
                                        .clicked()
                                    {
                                        action = Some(CardAction::Check);
                                    }
                                }
                                _ => {
                                    if ui
                                        .add_sized(
                                            [main_w, 34.0],
                                            egui::Button::new(
                                                RichText::new("OPEN")
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .strong()
                                                    .color(pal.text),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::new(1.0_f32, pal.border_strong))
                                            .corner_radius(CornerRadius::same(2)),
                                        )
                                        .clicked()
                                    {
                                        action = Some(CardAction::Launch);
                                    }
                                }
                            }

                            if has_2d
                                && ui
                                    .add_sized(
                                        [42.0, 34.0],
                                        egui::Button::new(
                                            RichText::new("2D")
                                                .font(FontId::new(11.0, FontFamily::Monospace))
                                                .strong()
                                                .color(pal.text),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::new(1.0_f32, pal.border))
                                        .corner_radius(CornerRadius::same(2)),
                                    )
                                    .on_hover_text("Launch LiquidRust in 2D planar mode")
                                    .clicked()
                            {
                                action = Some(CardAction::Launch2D);
                            }

                            let menu_btn = ui.add_sized(
                                [34.0, 34.0],
                                egui::Button::new(
                                    RichText::new("...")
                                        .font(FontId::new(11.0, FontFamily::Monospace))
                                        .color(pal.text),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(2)),
                            );
                            menu_btn.context_menu(|ui| {
                                render_app_menu_items(
                                    ui,
                                    id,
                                    installed.as_ref(),
                                    release.as_ref(),
                                    &mut action,
                                );
                            });
                            if menu_btn.clicked() {
                                action = Some(CardAction::OpenDetails);
                            }
                        });
                    }
                }
            });

        if let Some(act) = action {
            self.apply_card_action(id, act, ctx);
        }
    }

    fn render_table(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
        ids: &[AppId],
    ) {
        Frame::new()
            .fill(pal.card)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .corner_radius(CornerRadius::same(2))
            .show(ui, |ui| {
                let w = ui.available_width();
                // Header row
                Frame::new()
                    .fill(pal.surface)
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width((w - 28.0).max(300.0));
                        ui.horizontal(|ui| {
                            table_col_header(ui, pal, "APP", 250.0);
                            table_col_header(ui, pal, "ENGINE", 170.0);
                            table_col_header(ui, pal, "STATUS", 180.0);
                            table_col_header(ui, pal, "INSTALLED", 90.0);
                            table_col_header(ui, pal, "LATEST", 90.0);
                            table_col_header(ui, pal, "RELEASED", 105.0);
                        });
                    });

                for &id in ids {
                    let Some(app) = self.apps.get(&id) else {
                        continue;
                    };
                    let meta = app.meta;
                    let accent =
                        Color32::from_rgb(meta.accent_rgb[0], meta.accent_rgb[1], meta.accent_rgb[2]);
                    let status = app.status();
                    let installed = app.installed.clone();
                    let release = app.release.clone();
                    let phase = app.phase.clone();
                    let icon = app.icon.clone();
                    let mut action: Option<CardAction> = None;

                    let sep_y = ui.cursor().min.y;
                    ui.painter().line_segment(
                        [Pos2::new(ui.min_rect().left(), sep_y), Pos2::new(ui.min_rect().left() + w, sep_y)],
                        Stroke::new(1.0_f32, pal.border),
                    );

                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.set_width((w - 28.0).max(300.0));
                            ui.horizontal(|ui| {
                                // APP col
                                ui.allocate_ui_with_layout(
                                    Vec2::new(250.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        if let Some(tex) = &icon {
                                            let (rect, _) = ui.allocate_exact_size(
                                                Vec2::splat(36.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().image(
                                                tex.id(),
                                                rect,
                                                Rect::from_min_max(
                                                    Pos2::ZERO,
                                                    Pos2::new(1.0, 1.0),
                                                ),
                                                Color32::WHITE,
                                            );
                                        }
                                        ui.add_space(6.0);
                                        ui.vertical(|ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 0.0;
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(meta.title_prefix)
                                                                .size(14.0)
                                                                .strong()
                                                                .color(pal.text),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .clicked()
                                                {
                                                    action = Some(CardAction::OpenDetails);
                                                }
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(meta.title_accent)
                                                                .size(14.0)
                                                                .strong()
                                                                .color(accent),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .clicked()
                                                {
                                                    action = Some(CardAction::OpenDetails);
                                                }
                                            });
                                            ui.label(
                                                RichText::new(meta.tagline)
                                                    .size(11.0)
                                                    .color(pal.muted),
                                            );
                                        });
                                    },
                                );

                                // ENGINE col
                                ui.allocate_ui_with_layout(
                                    Vec2::new(170.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(meta.engine_label)
                                                .size(11.5)
                                                .color(pal.muted),
                                        );
                                    },
                                );

                                // STATUS col
                                ui.allocate_ui_with_layout(
                                    Vec2::new(180.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        render_status_badge(ui, pal, status);
                                    },
                                );

                                // INSTALLED col
                                ui.allocate_ui_with_layout(
                                    Vec2::new(90.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let inst_txt = installed
                                            .as_ref()
                                            .map_or("—", |i| i.version.as_str());
                                        ui.label(
                                            RichText::new(inst_txt)
                                                .font(FontId::new(12.0, FontFamily::Monospace))
                                                .color(pal.text),
                                        );
                                    },
                                );

                                // LATEST col
                                ui.allocate_ui_with_layout(
                                    Vec2::new(90.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let rel_txt = release
                                            .as_ref()
                                            .map_or("—", |r| r.version.as_str());
                                        let rel_col = if status == AppStatus::UpdateAvailable {
                                            pal.badge_amber
                                        } else {
                                            pal.text
                                        };
                                        ui.label(
                                            RichText::new(rel_txt)
                                                .font(FontId::new(12.0, FontFamily::Monospace))
                                                .color(rel_col),
                                        );
                                    },
                                );

                                // RELEASED col
                                ui.allocate_ui_with_layout(
                                    Vec2::new(105.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let date = release
                                            .as_ref()
                                            .map(|r| format_release_date(&r.published_at))
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or_else(|| "—".to_string());
                                        ui.label(
                                            RichText::new(date).size(11.5).color(pal.muted),
                                        );
                                    },
                                );

                                // ACTIONS col
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if matches!(phase, AppPhase::Downloading { .. }) {
                                        if ui
                                            .add_sized(
                                                [30.0, 30.0],
                                                egui::Button::new("✕")
                                                    .fill(pal.card_hover)
                                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                                    .corner_radius(CornerRadius::same(2)),
                                            )
                                            .clicked()
                                        {
                                            action = Some(CardAction::Cancel);
                                        }
                                        if let AppPhase::Downloading { downloaded, total } = phase {
                                            let pct = if total > 0 {
                                                ((downloaded as f32 / total as f32) * 100.0).round()
                                                    as u32
                                            } else {
                                                0
                                            };
                                            ui.label(
                                                RichText::new(format!("{}%", pct))
                                                    .font(FontId::new(
                                                        11.0,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .color(pal.muted),
                                            );
                                        }
                                    } else {
                                        let menu_btn = ui.add_sized(
                                            [30.0, 30.0],
                                            egui::Button::new("...")
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::new(1.0_f32, pal.border))
                                                .corner_radius(CornerRadius::same(2)),
                                        );
                                        menu_btn.context_menu(|ui| {
                                            render_app_menu_items(
                                                ui,
                                                id,
                                                installed.as_ref(),
                                                release.as_ref(),
                                                &mut action,
                                            );
                                        });
                                        if menu_btn.clicked() {
                                            action = Some(CardAction::OpenDetails);
                                        }

                                        let (btn_lbl, is_primary) = match status {
                                            AppStatus::NotInstalled => ("INSTALL", true),
                                            AppStatus::UpdateAvailable => ("UPDATE", true),
                                            AppStatus::Installing => ("INSTALLING", false),
                                            AppStatus::Error if installed.is_none() => ("RETRY", true),
                                            _ => ("OPEN", false),
                                        };
                                        let btn = ui.add_sized(
                                            [106.0, 30.0],
                                            egui::Button::new(
                                                RichText::new(btn_lbl)
                                                    .font(FontId::new(
                                                        10.5,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .strong()
                                                    .color(if is_primary {
                                                        pal.primary_fg
                                                    } else {
                                                        pal.text
                                                    }),
                                            )
                                            .fill(if is_primary {
                                                pal.primary_bg
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .stroke(if is_primary {
                                                Stroke::NONE
                                            } else {
                                                Stroke::new(1.0_f32, pal.border_strong)
                                            })
                                            .corner_radius(CornerRadius::same(2)),
                                        );
                                        if btn.clicked() {
                                            action = Some(match status {
                                                AppStatus::NotInstalled
                                                | AppStatus::UpdateAvailable => {
                                                    CardAction::InstallOrUpdate
                                                }
                                                AppStatus::Error if installed.is_none() => {
                                                    CardAction::Check
                                                }
                                                _ => CardAction::Launch,
                                            });
                                        }
                                    }
                                });
                            });
                        });

                    if let Some(act) = action {
                        self.apply_card_action(id, act, ctx);
                    }
                }
            });
    }

    fn apply_card_action(&mut self, id: AppId, act: CardAction, ctx: &egui::Context) {
        match act {
            CardAction::Launch => self.launch(id, &[]),
            CardAction::Launch2D => self.launch(id, &["--2d"]),
            CardAction::InstallOrUpdate => self.spawn_install_or_update(id, ctx),
            CardAction::Check => self.spawn_check_app(id, ctx),
            CardAction::Cancel => self.cancel_download(id),
            CardAction::Uninstall => self.uninstall(id),
            CardAction::OpenDetails => self.details_app = Some(id),
        }
    }

    fn render_details_modal(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(id) = self.details_app else {
            return;
        };
        let Some(app) = self.apps.get(&id) else {
            self.details_app = None;
            return;
        };
        let meta = app.meta;
        let installed = app.installed.clone();
        let release = app.release.clone();
        let phase = app.phase.clone();
        let status = app.status();
        let mut open = true;
        let mut pending: Option<CardAction> = None;

        egui::Window::new(format!("{} — Details", meta.full_name))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(560.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = &app.icon {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
                        ui.painter().image(
                            tex.id(),
                            rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    ui.vertical(|ui| {
                        ui.label(RichText::new(meta.full_name).size(18.0).strong());
                        ui.label(RichText::new(meta.engine_label).size(12.0).color(pal.muted));
                    });
                });
                ui.add_space(8.0);
                ui.label(meta.description);
                ui.add_space(10.0);

                Frame::new()
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        if let Some(inst) = &installed {
                            ui.label(format!("Installed version: {}", inst.version));
                            ui.label(format!("Executable: {}", inst.path.display()));
                            ui.label(format!(
                                "Integrity: {}",
                                if inst.sha256_verified {
                                    "SHA-256 verified"
                                } else {
                                    "Executable header validated (release has no SHA256SUMS.txt or pre-existing)"
                                }
                            ));
                            if !inst.shadowed_paths.is_empty() {
                                let list: Vec<String> = inst
                                    .shadowed_paths
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect();
                                ui.label(
                                    RichText::new(format!(
                                        "Other copy on disk: {}",
                                        list.join(", ")
                                    ))
                                    .color(pal.badge_amber),
                                );
                            }
                        } else {
                            ui.label("Not currently installed.");
                        }

                        if let Some(rel) = &release {
                            ui.separator();
                            ui.label(format!(
                                "Latest release: {} [{}] ({}) via {}",
                                rel.title,
                                rel.tag_name,
                                format_release_date(&rel.published_at),
                                rel.source_label
                            ));
                            ui.label(format!("Package: {}", rel.asset_name));
                        }
                        if let AppPhase::Error(err) = &phase {
                            ui.label(RichText::new(format!("Error: {}", err)).color(pal.badge_red));
                        }
                    });

                if let Some(rel) = &release {
                    if !rel.notes.is_empty() {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("Release Notes")
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .strong()
                                .color(pal.muted),
                        );
                        egui::ScrollArea::vertical()
                            .max_height(190.0)
                            .show(ui, |ui| {
                                ui.label(&rel.notes);
                            });
                    }
                }

                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if installed.is_some() {
                        if ui.button("Open").clicked() {
                            pending = Some(CardAction::Launch);
                        }
                        if id == AppId::LiquidRust && ui.button("Open 2D Mode").clicked() {
                            pending = Some(CardAction::Launch2D);
                        }
                        if status == AppStatus::UpdateAvailable {
                            if ui.button("Update Now").clicked() {
                                pending = Some(CardAction::InstallOrUpdate);
                            }
                        } else if ui.button("Reinstall").clicked() {
                            pending = Some(CardAction::InstallOrUpdate);
                        }
                        if installed.as_ref().is_some_and(|i| i.writable)
                            && ui.button("Uninstall").clicked()
                        {
                            pending = Some(CardAction::Uninstall);
                        }
                        if let Some(inst) = &installed {
                            if let Some(parent) = inst.path.parent() {
                                if ui.button("Open Folder").clicked() {
                                    open_url_or_folder(&parent.to_string_lossy());
                                }
                            }
                        }
                    } else if ui.button("Install").clicked() {
                        pending = Some(CardAction::InstallOrUpdate);
                    }
                    if ui.button("GitHub Releases").clicked() {
                        let url = release
                            .as_ref()
                            .map(|r| r.html_url.as_str())
                            .filter(|u| !u.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("{}/releases", meta.github_url));
                        open_url_or_folder(&url);
                    }
                });
            });

        if !open {
            self.details_app = None;
        }
        if let Some(act) = pending {
            self.apply_card_action(id, act, ctx);
        }
    }

    fn render_settings_modal(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = self.show_settings;
        let mut changed = false;

        egui::Window::new("Launcher Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(430.0)
            .show(ctx, |ui| {
                ui.label(RichText::new("Theme").strong());
                ui.horizontal(|ui| {
                    for (mode, lbl) in [
                        (ThemeMode::System, "System"),
                        (ThemeMode::Dark, "Dark"),
                        (ThemeMode::Light, "Light"),
                    ] {
                        if ui
                            .radio_value(&mut self.state.settings.theme, mode, lbl)
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });

                ui.add_space(10.0);
                ui.label(RichText::new("Default Install Directory").strong());
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.install_dir_input)
                            .desired_width(290.0),
                    );
                    if ui.button("Apply").clicked() {
                        let trimmed = self.install_dir_input.trim();
                        if !trimmed.is_empty() {
                            self.state.settings.install_dir = PathBuf::from(trimmed);
                            changed = true;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui.small_button("Default").clicked() {
                        let p = default_install_dir();
                        self.install_dir_input = p.to_string_lossy().into_owned();
                        self.state.settings.install_dir = p;
                        changed = true;
                    }
                    #[cfg(unix)]
                    if ui.small_button("~/.local/bin").clicked() {
                        let p = home_dir().join(".local").join("bin");
                        self.install_dir_input = p.to_string_lossy().into_owned();
                        self.state.settings.install_dir = p;
                        changed = true;
                    }
                    #[cfg(unix)]
                    if ui.small_button("~/bin").clicked() {
                        let p = home_dir().join("bin");
                        self.install_dir_input = p.to_string_lossy().into_owned();
                        self.state.settings.install_dir = p;
                        changed = true;
                    }
                    #[cfg(target_os = "macos")]
                    if ui.small_button("/usr/local/bin").clicked() {
                        let p = PathBuf::from("/usr/local/bin");
                        self.install_dir_input = p.to_string_lossy().into_owned();
                        self.state.settings.install_dir = p;
                        changed = true;
                    }
                });

                ui.add_space(10.0);
                #[cfg(not(target_os = "macos"))]
                {
                    let label = if cfg!(windows) {
                        "Create Start Menu shortcuts"
                    } else {
                        "Create desktop menu entries & icons"
                    };
                    if ui
                        .checkbox(&mut self.state.settings.desktop_integration, label)
                        .changed()
                    {
                        changed = true;
                    }
                }
                if ui
                    .checkbox(
                        &mut self.state.settings.auto_check_on_start,
                        "Check for updates on startup",
                    )
                    .changed()
                {
                    changed = true;
                }
            });

        self.show_settings = open;
        if changed {
            self.rescan_apps();
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();
        if !self.initial_check_triggered {
            self.initial_check_triggered = true;
            if self.state.settings.auto_check_on_start {
                self.spawn_check_all(ctx);
            }
        }

        let dark = self.resolve_dark_mode(ctx);
        let pal = Palette::for_mode(dark);
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = pal.bg;
        visuals.window_fill = pal.card;
        visuals.window_stroke = Stroke::new(1.0_f32, pal.border_strong);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
        ctx.set_visuals(visuals);

        self.render_top_bar(ctx, &pal);
        self.render_footer(ctx, &pal);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(pal.bg).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                self.render_toolbar(ui, ctx, &pal);
                ui.add_space(16.0);
                let ids = self.visible_app_ids();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    match self.state.settings.view {
                        ViewMode::Grid => self.render_grid(ui, ctx, &pal, &ids),
                        ViewMode::Table => self.render_table(ui, ctx, &pal, &ids),
                    }
                });
            });

        self.render_details_modal(ctx, &pal);
        self.render_settings_modal(ctx);
    }
}

#[derive(Clone, Copy)]
enum CardAction {
    Launch,
    Launch2D,
    InstallOrUpdate,
    Check,
    Cancel,
    Uninstall,
    OpenDetails,
}

fn status_rank(s: AppStatus) -> u8 {
    match s {
        AppStatus::UpdateAvailable => 0,
        AppStatus::Downloading | AppStatus::Installing => 1,
        AppStatus::NotInstalled => 2,
        AppStatus::Error => 3,
        AppStatus::UpToDate => 4,
    }
}

fn render_status_badge(ui: &mut egui::Ui, pal: &Palette, status: AppStatus) {
    let (label, color) = match status {
        AppStatus::UpToDate => ("INSTALLED · UP TO DATE", pal.badge_green),
        AppStatus::UpdateAvailable => ("UPDATE AVAILABLE", pal.badge_amber),
        AppStatus::NotInstalled => ("AVAILABLE TO INSTALL", pal.badge_blue),
        AppStatus::Downloading => ("DOWNLOADING...", pal.badge_indigo),
        AppStatus::Installing => ("INSTALLING...", pal.badge_indigo),
        AppStatus::Error => ("CHECK FAILED", pal.badge_red),
    };
    let fill = if pal.dark {
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 20)
    } else {
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 18)
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.55)))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(
                RichText::new(label)
                    .font(FontId::new(10.0, FontFamily::Monospace))
                    .strong()
                    .color(color),
            );
        });
}

fn format_version_summary(
    installed: Option<&DetectedInstall>,
    release: Option<&ReleaseInfo>,
    phase: &AppPhase,
) -> String {
    if let AppPhase::Error(err) = phase {
        return err.clone();
    }
    let date_suffix = release
        .map(|r| format_release_date(&r.published_at))
        .filter(|s| !s.is_empty())
        .map(|d| format!(" · {}", d))
        .unwrap_or_default();

    match (installed, release) {
        (Some(inst), Some(rel))
            if compare_versions(&rel.version, &inst.version) == Ordering::Greater =>
        {
            format!(
                "{} installed → {} released{}",
                inst.version, rel.version, date_suffix
            )
        }
        (Some(inst), Some(rel)) => {
            let ver = if compare_versions(&inst.version, &rel.version) == Ordering::Greater {
                &inst.version
            } else {
                &rel.version
            };
            format!("Version {}{}", ver, date_suffix)
        }
        (Some(inst), None) => {
            let extra = if matches!(phase, AppPhase::Checking) {
                " · checking updates..."
            } else {
                ""
            };
            format!("Installed {}{}", inst.version, extra)
        }
        (None, Some(rel)) => format!("Version {}{}", rel.version, date_suffix),
        (None, None) => {
            if matches!(phase, AppPhase::Checking) {
                "Fetching latest release...".to_string()
            } else {
                "Release info unavailable".to_string()
            }
        }
    }
}

fn render_app_menu_items(
    ui: &mut egui::Ui,
    id: AppId,
    installed: Option<&DetectedInstall>,
    release: Option<&ReleaseInfo>,
    action: &mut Option<CardAction>,
) {
    if ui.button("Details & Release Notes").clicked() {
        *action = Some(CardAction::OpenDetails);
        ui.close_menu();
    }
    if installed.is_some() {
        if ui.button("Open").clicked() {
            *action = Some(CardAction::Launch);
            ui.close_menu();
        }
        if id == AppId::LiquidRust && ui.button("Open 2D Mode").clicked() {
            *action = Some(CardAction::Launch2D);
            ui.close_menu();
        }
    }
    if ui.button("Check for Updates").clicked() {
        *action = Some(CardAction::Check);
        ui.close_menu();
    }
    if release.is_some() && ui.button("Reinstall / Repair").clicked() {
        *action = Some(CardAction::InstallOrUpdate);
        ui.close_menu();
    }
    if let Some(inst) = installed {
        if let Some(parent) = inst.path.parent() {
            if ui.button("Open Install Folder").clicked() {
                open_url_or_folder(&parent.to_string_lossy());
                ui.close_menu();
            }
        }
        if inst.writable && ui.button("Uninstall").clicked() {
            *action = Some(CardAction::Uninstall);
            ui.close_menu();
        }
    }
}

fn table_col_header(ui: &mut egui::Ui, pal: &Palette, title: &str, width: f32) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 16.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(
                RichText::new(title)
                    .font(FontId::new(10.0, FontFamily::Monospace))
                    .strong()
                    .color(pal.muted),
            );
        },
    );
}

fn load_png_texture(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture(name, color, TextureOptions::LINEAR))
}

fn shorten_home(path: &Path) -> String {
    let home = home_dir();
    if let Ok(rel) = path.strip_prefix(&home) {
        format!("~/{}", rel.display()).to_ascii_uppercase()
    } else {
        path.display().to_string().to_ascii_uppercase()
    }
}
