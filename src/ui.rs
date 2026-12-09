use crate::catalog::{
    compare_versions, format_bytes, format_relative_age, format_release_date, AppId, AppMeta,
};
use crate::installer::{
    apply_launcher_update, detect_app, install_release, is_running_appimage, launch_app,
    open_url_or_folder, resolve_self_target, restart_self, self_update_writable, uninstall_app,
    DetectedInstall,
};
use crate::release::{
    download_and_verify, fetch_launcher_release, fetch_latest_release, ReleaseInfo,
    LAUNCHER_VERSION,
};
use crate::state::{
    default_install_dir, home_dir, load_state, now_epoch_secs, save_state, FilterTab,
    InstallKind, InstallRecord, LauncherState, SortOrder, ThemeMode, ViewMode,
};
use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, FontFamily, FontId, Frame, Layout, Margin,
    Pos2, Rect, RichText, Sense, Shadow, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::f32::consts::TAU;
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

#[derive(Clone, Debug)]
enum SelfUpdatePhase {
    Idle,
    Checking,
    UpToDate(String),
    Available(ReleaseInfo),
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: u64,
    },
    Ready {
        version: String,
        target: PathBuf,
    },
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
    SelfCheckFinished {
        result: Result<ReleaseInfo, String>,
    },
    SelfDownloadProgress {
        downloaded: u64,
        total: u64,
    },
    SelfInstallFinished {
        release: ReleaseInfo,
        result: Result<PathBuf, String>,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResolvedTheme {
    Obsidian,
    Blueprint,
    Paper,
}

impl ResolvedTheme {
    fn label(self) -> &'static str {
        match self {
            Self::Obsidian => "Obsidian",
            Self::Blueprint => "Blueprint",
            Self::Paper => "Paper",
        }
    }

    fn next_mode(self) -> ThemeMode {
        match self {
            Self::Obsidian => ThemeMode::Blueprint,
            Self::Blueprint => ThemeMode::Paper,
            Self::Paper => ThemeMode::Obsidian,
        }
    }

    fn is_dark(self) -> bool {
        !matches!(self, Self::Paper)
    }
}

struct Palette {
    theme: ResolvedTheme,
    canvas: Color32,
    panel: Color32,
    glass_panel: Color32,
    glass_card: Color32,
    widget: Color32,
    widget_hover: Color32,
    border: Color32,
    border_glow: Color32,
    glass_edge: Color32,
    glass_specular: Color32,
    aura_a: Color32,
    aura_b: Color32,
    aura_c: Color32,
    shadow: Color32,
    text: Color32,
    secondary: Color32,
    muted: Color32,
    accent: Color32,
    cta_bg: Color32,
    cta_fg: Color32,
    ok: Color32,
    warn: Color32,
    info: Color32,
    busy: Color32,
    err: Color32,
}

impl Palette {
    fn for_theme(theme: ResolvedTheme) -> Self {
        match theme {
            ResolvedTheme::Obsidian => Self {
                theme,
                canvas: Color32::from_rgb(7, 9, 17),
                panel: Color32::from_rgb(13, 16, 28),
                glass_panel: Color32::from_rgba_unmultiplied(15, 19, 34, 214),
                glass_card: Color32::from_rgba_unmultiplied(12, 16, 28, 232),
                widget: Color32::from_rgba_unmultiplied(255, 255, 255, 10),
                widget_hover: Color32::from_rgba_unmultiplied(255, 255, 255, 22),
                border: Color32::from_rgba_unmultiplied(255, 255, 255, 22),
                border_glow: Color32::from_rgba_unmultiplied(216, 228, 255, 76),
                glass_edge: Color32::from_rgba_unmultiplied(220, 232, 255, 86),
                glass_specular: Color32::from_rgba_unmultiplied(210, 224, 255, 26),
                aura_a: Color32::from_rgb(56, 189, 248),
                aura_b: Color32::from_rgb(124, 58, 237),
                aura_c: Color32::from_rgb(30, 64, 175),
                shadow: Color32::from_rgba_unmultiplied(0, 2, 10, 140),
                text: Color32::from_rgb(243, 246, 252),
                secondary: Color32::from_rgb(164, 174, 194),
                muted: Color32::from_rgb(104, 116, 140),
                accent: Color32::from_rgb(56, 189, 248),
                cta_bg: Color32::from_rgb(56, 189, 248),
                cta_fg: Color32::from_rgb(7, 13, 22),
                ok: Color32::from_rgb(52, 211, 153),
                warn: Color32::from_rgb(251, 191, 36),
                info: Color32::from_rgb(56, 189, 248),
                busy: Color32::from_rgb(167, 139, 250),
                err: Color32::from_rgb(248, 113, 113),
            },
            ResolvedTheme::Blueprint => Self {
                theme,
                canvas: Color32::from_rgb(5, 11, 26),
                panel: Color32::from_rgb(9, 20, 44),
                glass_panel: Color32::from_rgba_unmultiplied(12, 24, 54, 214),
                glass_card: Color32::from_rgba_unmultiplied(10, 21, 46, 232),
                widget: Color32::from_rgba_unmultiplied(186, 230, 253, 13),
                widget_hover: Color32::from_rgba_unmultiplied(186, 230, 253, 26),
                border: Color32::from_rgba_unmultiplied(180, 224, 255, 26),
                border_glow: Color32::from_rgba_unmultiplied(185, 228, 255, 80),
                glass_edge: Color32::from_rgba_unmultiplied(195, 232, 255, 90),
                glass_specular: Color32::from_rgba_unmultiplied(175, 220, 255, 28),
                aura_a: Color32::from_rgb(56, 189, 248),
                aura_b: Color32::from_rgb(79, 70, 229),
                aura_c: Color32::from_rgb(14, 165, 233),
                shadow: Color32::from_rgba_unmultiplied(2, 6, 20, 140),
                text: Color32::from_rgb(232, 244, 255),
                secondary: Color32::from_rgb(166, 202, 240),
                muted: Color32::from_rgb(112, 154, 202),
                accent: Color32::from_rgb(56, 189, 248),
                cta_bg: Color32::from_rgb(56, 189, 248),
                cta_fg: Color32::from_rgb(6, 18, 34),
                ok: Color32::from_rgb(52, 211, 153),
                warn: Color32::from_rgb(251, 191, 36),
                info: Color32::from_rgb(125, 211, 252),
                busy: Color32::from_rgb(192, 132, 252),
                err: Color32::from_rgb(251, 113, 133),
            },
            ResolvedTheme::Paper => Self {
                theme,
                canvas: Color32::from_rgb(235, 241, 249),
                panel: Color32::from_rgb(245, 249, 254),
                glass_panel: Color32::from_rgba_unmultiplied(255, 255, 255, 214),
                glass_card: Color32::from_rgba_unmultiplied(255, 255, 255, 224),
                widget: Color32::from_rgba_unmultiplied(255, 255, 255, 165),
                widget_hover: Color32::from_rgba_unmultiplied(255, 255, 255, 236),
                border: Color32::from_rgba_unmultiplied(148, 168, 198, 96),
                border_glow: Color32::from_rgba_unmultiplied(255, 255, 255, 225),
                glass_edge: Color32::from_rgba_unmultiplied(255, 255, 255, 195),
                glass_specular: Color32::from_rgba_unmultiplied(255, 255, 255, 58),
                aura_a: Color32::from_rgb(56, 189, 248),
                aura_b: Color32::from_rgb(167, 139, 250),
                aura_c: Color32::from_rgb(52, 211, 153),
                shadow: Color32::from_rgba_unmultiplied(24, 48, 92, 24),
                text: Color32::from_rgb(18, 28, 44),
                secondary: Color32::from_rgb(66, 82, 108),
                muted: Color32::from_rgb(98, 116, 142),
                accent: Color32::from_rgb(2, 132, 199),
                cta_bg: Color32::from_rgb(2, 132, 199),
                cta_fg: Color32::from_rgb(255, 255, 255),
                ok: Color32::from_rgb(5, 150, 105),
                warn: Color32::from_rgb(217, 119, 6),
                info: Color32::from_rgb(2, 132, 199),
                busy: Color32::from_rgb(124, 58, 237),
                err: Color32::from_rgb(220, 38, 38),
            },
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
    self_update: SelfUpdatePhase,
    self_cancel: Option<Arc<AtomicBool>>,
    self_restart_after: bool,
    self_banner_dismissed: bool,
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
            self_update: SelfUpdatePhase::Idle,
            self_cancel: None,
            self_restart_after: false,
            self_banner_dismissed: false,
        }
    }

    fn resolve_theme(&self, ctx: &egui::Context) -> ResolvedTheme {
        match self.state.settings.theme {
            ThemeMode::Obsidian => ResolvedTheme::Obsidian,
            ThemeMode::Blueprint => ResolvedTheme::Blueprint,
            ThemeMode::Paper => ResolvedTheme::Paper,
            ThemeMode::System => {
                if ctx.style().visuals.dark_mode {
                    ResolvedTheme::Obsidian
                } else {
                    ResolvedTheme::Paper
                }
            }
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

    fn spawn_self_check(&mut self, ctx: &egui::Context) {
        if matches!(
            self.self_update,
            SelfUpdatePhase::Checking
                | SelfUpdatePhase::Downloading { .. }
                | SelfUpdatePhase::Ready { .. }
        ) {
            return;
        }
        self.self_update = SelfUpdatePhase::Checking;
        let running_appimage = is_running_appimage();
        let tx = self.tx.clone();
        let repaint_ctx = ctx.clone();

        std::thread::spawn(move || {
            let result = fetch_launcher_release(running_appimage);
            let _ = tx.send(WorkerEvent::SelfCheckFinished { result });
            repaint_ctx.request_repaint();
        });
    }

    fn spawn_self_apply(
        &mut self,
        release: ReleaseInfo,
        restart_after: bool,
        ctx: &egui::Context,
    ) {
        if matches!(self.self_update, SelfUpdatePhase::Downloading { .. }) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.self_cancel = Some(Arc::clone(&cancel));
        self.self_restart_after = restart_after;
        self.self_banner_dismissed = false;
        self.self_update = SelfUpdatePhase::Downloading {
            release: release.clone(),
            downloaded: 0,
            total: release.asset_size,
        };

        let tx = self.tx.clone();
        let repaint_ctx = ctx.clone();

        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress_ctx = repaint_ctx.clone();
            let dl_res = download_and_verify(&release, &cancel, |downloaded, total| {
                let _ = progress_tx.send(WorkerEvent::SelfDownloadProgress { downloaded, total });
                progress_ctx.request_repaint();
            });
            let result = match dl_res {
                Ok(bytes) => apply_launcher_update(&release, &bytes),
                Err(e) => Err(e),
            };
            let _ = tx.send(WorkerEvent::SelfInstallFinished { release, result });
            repaint_ctx.request_repaint();
        });
    }

    fn cancel_self_update(&mut self) {
        if let Some(flag) = &self.self_cancel {
            flag.store(true, AtomicOrdering::Relaxed);
        }
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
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
                WorkerEvent::SelfCheckFinished { result } => match result {
                    Ok(rel) => {
                        if compare_versions(&rel.version, LAUNCHER_VERSION) == Ordering::Greater {
                            if self.state.settings.auto_update_launcher && self_update_writable() {
                                self.spawn_self_apply(rel, false, ctx);
                            } else {
                                self.self_banner_dismissed = false;
                                self.self_update = SelfUpdatePhase::Available(rel);
                            }
                        } else {
                            self.self_update = SelfUpdatePhase::UpToDate(rel.version);
                        }
                    }
                    Err(e) => {
                        self.self_banner_dismissed = false;
                        self.self_update = SelfUpdatePhase::Error(e);
                    }
                },
                WorkerEvent::SelfDownloadProgress { downloaded, total } => {
                    if let SelfUpdatePhase::Downloading {
                        downloaded: d,
                        total: t,
                        ..
                    } = &mut self.self_update
                    {
                        *d = downloaded;
                        *t = total;
                    }
                }
                WorkerEvent::SelfInstallFinished { release, result } => {
                    self.self_cancel = None;
                    let restart_now = self.self_restart_after;
                    self.self_restart_after = false;
                    match result {
                        Ok(target) => {
                            if restart_now {
                                self.trigger_self_restart(&target, ctx);
                            } else {
                                self.self_banner_dismissed = false;
                                self.banner_message = Some((
                                    format!(
                                        "Launcher v{} staged; restart to apply",
                                        release.version
                                    ),
                                    false,
                                ));
                                self.self_update = SelfUpdatePhase::Ready {
                                    version: release.version,
                                    target,
                                };
                            }
                        }
                        Err(e) => {
                            if e == "Download cancelled" {
                                self.self_banner_dismissed = false;
                                self.self_update = SelfUpdatePhase::Available(release);
                            } else {
                                self.self_banner_dismissed = false;
                                self.self_update = SelfUpdatePhase::Error(e);
                            }
                        }
                    }
                }
            }
        }
    }

    fn trigger_self_restart(&mut self, target: &std::path::Path, ctx: &egui::Context) {
        match restart_self(target) {
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => {
                self.self_banner_dismissed = false;
                self.self_update = SelfUpdatePhase::Error(e);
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
                    || app.meta.discipline.to_ascii_lowercase().contains(&query)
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
        let screen_w = ctx.screen_rect().width();
        let pill_w = glass_content_width(screen_w);

        egui::Area::new(egui::Id::new("floating_glass_nav"))
            .order(egui::Order::Middle)
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 14.0))
            .interactable(true)
            .show(ctx, |ui| {
                let nav_resp = glass_frame(
                    pal.glass_panel,
                    Color32::TRANSPARENT,
                    25,
                    Margin::symmetric(16, 9),
                    pal.shadow,
                )
                .show(ui, |ui| {
                    ui.set_width((pill_w - 32.0).max(420.0));
                    ui.horizontal(|ui| {
                        let (emblem_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                        ui.painter().rect_filled(
                            emblem_rect,
                            CornerRadius::same(8),
                            Color32::from_rgb(92, 68, 198),
                        );
                        paint_physics_emblem(
                            ui.painter(),
                            emblem_rect.shrink(3.0),
                            Color32::from_rgb(230, 236, 255),
                            Color32::WHITE,
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("PolyChroms")
                                .size(14.5)
                                .strong()
                                .color(pal.text),
                        );
                        ui.label(
                            RichText::new("physim")
                                .font(FontId::new(11.5, FontFamily::Monospace))
                                .color(pal.muted),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let settings_btn = ui.add(
                                egui::Button::new(
                                    RichText::new("Settings")
                                        .size(12.0)
                                        .color(if self.show_settings {
                                            pal.cta_fg
                                        } else {
                                            pal.secondary
                                        }),
                                )
                                .fill(if self.show_settings {
                                    pal.cta_bg
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(12)),
                            );
                            if settings_btn.clicked() {
                                self.show_settings = !self.show_settings;
                            }

                            let apps_checking = self
                                .apps
                                .values()
                                .any(|a| matches!(a.phase, AppPhase::Checking));
                            let self_phase = self.self_update.clone();
                            let self_writable = self_update_writable();
                            let btn_mode = sync_button_mode(
                                &self_phase,
                                self_writable,
                                self.self_restart_after,
                                apps_checking,
                            );
                            let (btn_label, btn_fill, btn_stroke, btn_fg, btn_enabled, btn_tip) =
                                match btn_mode {
                                    SyncButtonMode::UpdateAndRestart => {
                                        let tip = match &self_phase {
                                            SelfUpdatePhase::Available(rel) => format!(
                                                "Update launcher v{} -> v{} and restart",
                                                LAUNCHER_VERSION, rel.version
                                            ),
                                            SelfUpdatePhase::Ready { version, .. } => {
                                                format!("Restart launcher to apply v{}", version)
                                            }
                                            _ => "Finish launcher update and restart".to_string(),
                                        };
                                        (
                                            "Update & Restart",
                                            pal.ok,
                                            Stroke::NONE,
                                            pal.cta_fg,
                                            true,
                                            tip,
                                        )
                                    }
                                    SyncButtonMode::Updating => (
                                        "Updating...",
                                        pal.widget,
                                        Stroke::new(1.0_f32, pal.busy.gamma_multiply(0.5)),
                                        pal.busy,
                                        false,
                                        "Downloading and applying launcher update".to_string(),
                                    ),
                                    SyncButtonMode::Syncing => (
                                        "Syncing...",
                                        pal.widget,
                                        Stroke::new(1.0_f32, pal.border),
                                        pal.secondary,
                                        false,
                                        "Checking GitHub for latest launcher and simulator builds"
                                            .to_string(),
                                    ),
                                    SyncButtonMode::Sync => (
                                        "Sync",
                                        pal.widget,
                                        Stroke::new(1.0_f32, pal.border),
                                        pal.text,
                                        true,
                                        "Check GitHub for latest launcher and simulator builds"
                                            .to_string(),
                                    ),
                                };
                            let mut label_rt = RichText::new(btn_label).size(12.0).color(btn_fg);
                            if btn_mode == SyncButtonMode::UpdateAndRestart {
                                label_rt = label_rt.strong();
                            }
                            if ui
                                .add_enabled(
                                    btn_enabled,
                                    egui::Button::new(label_rt)
                                        .fill(btn_fill)
                                        .stroke(btn_stroke)
                                        .corner_radius(CornerRadius::same(12)),
                                )
                                .on_hover_text(btn_tip)
                                .clicked()
                            {
                                match btn_mode {
                                    SyncButtonMode::UpdateAndRestart => match self_phase {
                                        SelfUpdatePhase::Available(rel) => {
                                            self.spawn_self_apply(rel, true, ctx);
                                        }
                                        SelfUpdatePhase::Downloading { .. } => {
                                            self.self_restart_after = true;
                                        }
                                        SelfUpdatePhase::Ready { target, .. } => {
                                            self.trigger_self_restart(&target, ctx);
                                        }
                                        _ => {}
                                    },
                                    SyncButtonMode::Sync => {
                                        self.rescan_apps();
                                        self.spawn_check_all(ctx);
                                        self.spawn_self_check(ctx);
                                    }
                                    SyncButtonMode::Syncing | SyncButtonMode::Updating => {}
                                }
                            }

                            let theme_lbl = pal.theme.label();
                            let theme_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(theme_lbl).size(12.0).color(pal.secondary),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(12)),
                            );
                            if theme_btn
                                .on_hover_text(
                                    "Cycle theme: Obsidian Dark / CERN Blueprint / Solar Paper",
                                )
                                .clicked()
                            {
                                self.state.settings.theme = pal.theme.next_mode();
                                self.persist_state();
                            }

                            for (mode, label) in
                                [(ViewMode::Table, "Table"), (ViewMode::Grid, "Cards")]
                            {
                                let active = self.state.settings.view == mode;
                                let btn = ui.add(
                                    egui::Button::new(RichText::new(label).size(12.0).color(
                                        if active { pal.text } else { pal.muted },
                                    ))
                                    .fill(if active {
                                        pal.widget_hover
                                    } else {
                                        Color32::TRANSPARENT
                                    })
                                    .stroke(Stroke::new(
                                        1.0_f32,
                                        if active {
                                            pal.border
                                        } else {
                                            Color32::TRANSPARENT
                                        },
                                    ))
                                    .corner_radius(CornerRadius::same(12)),
                                );
                                if btn.clicked() && !active {
                                    self.state.settings.view = mode;
                                    self.persist_state();
                                }
                            }
                        });
                    });
                });
                paint_glass_sheen(ui.painter(), nav_resp.response.rect, 25.0, None, pal, false);
            });
    }

    fn render_footer(&mut self, ctx: &egui::Context, pal: &Palette) {
        let screen_w = ctx.screen_rect().width();
        let pill_w = glass_content_width(screen_w);

        egui::Area::new(egui::Id::new("floating_glass_footer"))
            .order(egui::Order::Middle)
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -12.0))
            .interactable(false)
            .show(ctx, |ui| {
                let ft_resp = glass_frame(
                    pal.glass_panel,
                    Color32::TRANSPARENT,
                    20,
                    Margin::symmetric(18, 8),
                    pal.shadow,
                )
                .show(ui, |ui| {
                    ui.set_width((pill_w - 36.0).max(400.0));
                    ui.horizontal(|ui| {
                        let any_checking = self
                            .apps
                            .values()
                            .any(|a| matches!(a.phase, AppPhase::Checking));
                        let installed_cnt =
                            self.apps.values().filter(|a| a.installed.is_some()).count();
                        let dot_color = if any_checking { pal.busy } else { pal.ok };
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 3.2_f32, dot_color);

                        let check_str = if any_checking {
                            "Syncing GitHub releases...".to_string()
                        } else if let Some(ts) = self.state.last_check_epoch {
                            format!(
                                "Synced {} · {}/{} labs installed",
                                format_relative_age(now_epoch_secs(), ts),
                                installed_cnt,
                                AppId::ALL.len()
                            )
                        } else {
                            format!(
                                "Local scan · {}/{} labs installed",
                                installed_cnt,
                                AppId::ALL.len()
                            )
                        };
                        ui.label(RichText::new(check_str).size(11.5).color(pal.secondary));

                        if let Some((msg, is_err)) = &self.banner_message {
                            ui.label(RichText::new("·").size(11.5).color(pal.muted));
                            ui.label(
                                RichText::new(msg.as_str())
                                    .size(11.5)
                                    .color(if *is_err { pal.err } else { pal.ok }),
                            );
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let os = std::env::consts::OS.to_ascii_lowercase();
                            let arch = std::env::consts::ARCH;
                            let dir = shorten_home(&self.state.settings.install_dir);
                            ui.label(
                                RichText::new(format!("{} {} · {}", os, arch, dir))
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(pal.muted),
                            );
                        });
                    });
                });
                paint_glass_sheen(ui.painter(), ft_resp.response.rect, 20.0, None, pal, false);
            });
    }

    fn render_self_update_banner(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
    ) {
        if self.self_banner_dismissed {
            return;
        }
        let phase = self.self_update.clone();
        let tint = match &phase {
            SelfUpdatePhase::Idle | SelfUpdatePhase::Checking | SelfUpdatePhase::UpToDate(_) => {
                return;
            }
            SelfUpdatePhase::Available(_) => pal.accent,
            SelfUpdatePhase::Downloading { .. } => pal.busy,
            SelfUpdatePhase::Ready { .. } => pal.ok,
            SelfUpdatePhase::Error(_) => pal.err,
        };

        let banner_resp = glass_frame(
            pal.glass_card,
            tint.gamma_multiply(0.58),
            14,
            Margin::symmetric(14, 9),
            pal.shadow,
        )
        .show(ui, |ui| {
                ui.horizontal(|ui| {
                    match &phase {
                        SelfUpdatePhase::Available(rel) => {
                            let writable = self_update_writable();
                            let msg = if writable {
                                format!(
                                    "LAUNCHER UPDATE · v{} -> v{} ({})",
                                    LAUNCHER_VERSION,
                                    rel.version,
                                    format_bytes(rel.asset_size)
                                )
                            } else {
                                format!(
                                    "LAUNCHER v{} AVAILABLE · install location read-only",
                                    rel.version
                                )
                            };
                            ui.label(
                                RichText::new(msg)
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .strong()
                                    .color(pal.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("✕")
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(pal.muted),
                                        )
                                        .fill(pal.widget)
                                        .stroke(Stroke::new(1.0_f32, pal.glass_edge))
                                        .corner_radius(CornerRadius::same(9)),
                                    )
                                    .clicked()
                                {
                                    self.self_banner_dismissed = true;
                                }
                                if writable {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("UPDATE & RESTART")
                                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                                    .strong()
                                                    .color(pal.cta_fg),
                                            )
                                            .fill(pal.cta_bg)
                                            .stroke(Stroke::new(1.0_f32, pal.glass_edge))
                                            .corner_radius(CornerRadius::same(9)),
                                        )
                                        .clicked()
                                    {
                                        self.spawn_self_apply(rel.clone(), true, ctx);
                                    }
                                } else if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("OPEN RELEASE")
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .strong()
                                                .color(pal.text),
                                        )
                                        .fill(pal.widget)
                                        .stroke(Stroke::new(1.0_f32, pal.glass_edge))
                                        .corner_radius(CornerRadius::same(9)),
                                    )
                                    .clicked()
                                {
                                    open_url_or_folder(&rel.html_url);
                                }
                            });
                        }
                        SelfUpdatePhase::Downloading {
                            release,
                            downloaded,
                            total,
                        } => {
                            let frac = if *total > 0 {
                                (*downloaded as f32 / *total as f32).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let pct = (frac * 100.0).round() as u32;
                            let msg = if *total > 0 && *downloaded >= *total {
                                format!("APPLYING LAUNCHER v{}...", release.version)
                            } else if *total > 0 {
                                format!(
                                    "DOWNLOADING LAUNCHER v{} · {} / {} ({}%)",
                                    release.version,
                                    format_bytes(*downloaded),
                                    format_bytes(*total),
                                    pct
                                )
                            } else {
                                format!(
                                    "DOWNLOADING LAUNCHER v{} · {}",
                                    release.version,
                                    format_bytes(*downloaded)
                                )
                            };
                            ui.label(
                                RichText::new(msg)
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .strong()
                                    .color(pal.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("CANCEL")
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(pal.text),
                                        )
                                        .fill(pal.widget)
                                        .stroke(Stroke::new(1.0_f32, pal.glass_edge))
                                        .corner_radius(CornerRadius::same(9)),
                                    )
                                    .clicked()
                                {
                                    self.cancel_self_update();
                                }
                                let (bar_rect, _) = ui
                                    .allocate_exact_size(Vec2::new(130.0, 6.0), Sense::hover());
                                ui.painter()
                                    .rect_filled(bar_rect, CornerRadius::same(3), pal.widget);
                                let fill_rect = Rect::from_min_size(
                                    bar_rect.min,
                                    Vec2::new(bar_rect.width() * frac, bar_rect.height()),
                                );
                                ui.painter()
                                    .rect_filled(fill_rect, CornerRadius::same(3), pal.busy);
                            });
                        }
                        SelfUpdatePhase::Ready { version, target } => {
                            ui.label(
                                RichText::new(format!(
                                    "LAUNCHER v{} READY · RESTART TO APPLY",
                                    version
                                ))
                                .font(FontId::new(10.5, FontFamily::Monospace))
                                .strong()
                                .color(pal.ok),
                            )
                            .on_hover_text(target.to_string_lossy().into_owned());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("LATER")
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(pal.muted),
                                        )
                                        .fill(pal.widget)
                                        .stroke(Stroke::new(1.0_f32, pal.glass_edge))
                                        .corner_radius(CornerRadius::same(9)),
                                    )
                                    .clicked()
                                {
                                    self.self_banner_dismissed = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("RESTART NOW")
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .strong()
                                                .color(pal.cta_fg),
                                        )
                                        .fill(pal.ok)
                                        .stroke(Stroke::new(1.0_f32, pal.glass_edge))
                                        .corner_radius(CornerRadius::same(9)),
                                    )
                                    .clicked()
                                {
                                    self.trigger_self_restart(target, ctx);
                                }
                            });
                        }
                        SelfUpdatePhase::Error(err) => {
                            ui.label(
                                RichText::new(format!("LAUNCHER UPDATE ERROR · {}", err))
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(pal.err),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("✕")
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(pal.muted),
                                        )
                                        .fill(pal.widget)
                                        .stroke(Stroke::new(1.0_f32, pal.glass_edge))
                                        .corner_radius(CornerRadius::same(9)),
                                    )
                                    .clicked()
                                {
                                    self.self_banner_dismissed = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("RETRY")
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(pal.text),
                                        )
                                        .fill(pal.widget)
                                        .stroke(Stroke::new(1.0_f32, pal.glass_edge))
                                        .corner_radius(CornerRadius::same(9)),
                                    )
                                    .clicked()
                                {
                                    self.spawn_self_check(ctx);
                                }
                            });
                        }
                        _ => {}
                    }
                });
            });
        paint_glass_sheen(ui.painter(), banner_resp.response.rect, 14.0, Some(tint), pal, false);
        ui.add_space(10.0);
    }

    fn render_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        let total = AppId::ALL.len();
        let installed_cnt = self.apps.values().filter(|a| a.installed.is_some()).count();
        let updates_cnt = self.apps.values().filter(|a| a.has_update()).count();
        let missing_cnt = total.saturating_sub(installed_cnt);

        let tb_resp = glass_frame(
            pal.glass_card,
            Color32::TRANSPARENT,
            16,
            Margin::symmetric(14, 9),
            pal.shadow,
        )
        .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for (tab, label, count) in [
                        (FilterTab::All, "All", total),
                        (FilterTab::Installed, "Online", installed_cnt),
                        (FilterTab::Updates, "Updates", updates_cnt),
                        (FilterTab::NotInstalled, "Available", missing_cnt),
                    ] {
                        let active = self.filter == tab;
                        let text = format!("{} {}", label, count);
                        let accent_tab = if tab == FilterTab::Updates && updates_cnt > 0 && !active {
                            pal.warn
                        } else if active {
                            pal.text
                        } else {
                            pal.secondary
                        };
                        let btn = ui.add(
                            egui::Button::new(
                                RichText::new(text)
                                    .size(11.5)
                                    .strong()
                                    .color(accent_tab),
                            )
                            .fill(if active { pal.widget_hover } else { pal.widget })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if tab == FilterTab::Updates && updates_cnt > 0 && !active {
                                    pal.warn.gamma_multiply(0.55)
                                } else if active {
                                    pal.border_glow
                                } else {
                                    pal.border
                                },
                            ))
                            .corner_radius(CornerRadius::same(12))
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
                                    RichText::new(format!("Update All ({})", updates_cnt))
                                        .size(11.5)
                                        .strong()
                                        .color(Color32::from_rgb(14, 18, 24)),
                                )
                                .fill(pal.warn)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(12))
                                .min_size(Vec2::new(0.0, 28.0)),
                            );
                            if btn.clicked() {
                                self.update_all(ctx);
                            }
                        }

                        let search_edit = egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Filter instruments...")
                            .desired_width(180.0)
                            .margin(Margin::symmetric(11, 5));
                        ui.add_sized([180.0, 28.0], search_edit);

                        if self.state.settings.view == ViewMode::Grid {
                            let sort_label = match self.state.settings.sort {
                                SortOrder::Suite => "Lab index",
                                SortOrder::Name => "Name",
                                SortOrder::Status => "Status",
                                SortOrder::ReleaseDate => "Release date",
                            };
                            egui::ComboBox::from_id_salt("sort_combo")
                                .selected_text(sort_label)
                                .width(115.0)
                                .show_ui(ui, |ui| {
                                    for (ord, name) in [
                                        (SortOrder::Suite, "Lab index"),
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
                                RichText::new("Order")
                                    .size(11.5)
                                    .color(pal.muted),
                            );
                        }
                    });
                });
            });
        paint_glass_sheen(ui.painter(), tb_resp.response.rect, 16.0, None, pal, false);
    }

    fn render_grid(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette, ids: &[AppId]) {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new("SIMULATION WORKBENCH")
                    .font(FontId::new(10.0, FontFamily::Monospace))
                    .color(pal.muted),
            );
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Instruments")
                        .size(21.0)
                        .strong()
                        .color(pal.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} labs", ids.len()))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(pal.muted),
                    );
                });
            });
        });
        ui.add_space(12.0);

        if ids.is_empty() {
            let empty_resp = glass_frame(
                pal.glass_card,
                Color32::TRANSPARENT,
                20,
                Margin::same(28),
                pal.shadow,
            )
            .show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new("No physics instruments match the current filter.")
                            .size(13.5)
                            .color(pal.muted),
                    );
                });
            });
            paint_glass_sheen(ui.painter(), empty_resp.response.rect, 20.0, None, pal, false);
            return;
        }

        let avail = ui.available_width().max(220.0);
        let gap = 14.0;
        let cols = grid_column_count(avail, gap);
        let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).floor();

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

        let border_col = if status == AppStatus::UpdateAvailable {
            pal.warn.gamma_multiply(0.55)
        } else {
            Color32::TRANSPARENT
        };

        let resp = glass_frame(
            pal.glass_card,
            border_col,
            20,
            Margin::same(18),
            pal.shadow,
        )
        .show(ui, |ui| {
                let inner_w = (width - 38.0).max(200.0);
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                let card_body_top = ui.cursor().min.y;

                // Quiet micro-header: index + discipline + GitHub link
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} · {}", meta.index_label, meta.discipline))
                            .font(FontId::new(9.5, FontFamily::Monospace))
                            .color(pal.muted),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("GitHub ↗")
                                        .size(11.0)
                                        .color(pal.muted),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            open_url_or_folder(meta.github_url);
                        }
                    });
                });

                ui.add_space(10.0);

                // Icon + crisp Title + concise description
                ui.horizontal(|ui| {
                    if let Some(tex) = &icon {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(12),
                            Color32::from_rgba_unmultiplied(10, 14, 24, 232),
                        );
                        ui.painter().image(
                            tex.id(),
                            rect.shrink(3.0),
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(12),
                            Stroke::new(1.0_f32, pal.border),
                            StrokeKind::Inside,
                        );
                    }
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        let text_w = (inner_w - 64.0).max(110.0);
                        ui.set_width(text_w);
                        ui.set_max_width(text_w);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let title_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(meta.title_prefix)
                                        .size(18.0)
                                        .strong()
                                        .color(pal.text),
                                )
                                .frame(false),
                            );
                            let accent_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(meta.title_accent)
                                        .size(18.0)
                                        .strong()
                                        .color(accent),
                                )
                                .frame(false),
                            );
                            if title_btn.clicked() || accent_btn.clicked() {
                                action = Some(CardAction::OpenDetails);
                            }
                        });
                        ui.label(RichText::new(meta.tagline).size(12.5).color(pal.secondary));
                    });
                });

                ui.add_space(10.0);

                // Dark glass pill chips + engine specs (matches polychroms.dev cards)
                ui.horizontal_wrapped(|ui| {
                    render_status_badge(ui, pal, status);
                    let version_line =
                        format_version_summary(installed.as_ref(), release.as_ref(), &phase);
                    Frame::new()
                        .fill(pal.widget)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(9, 3))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(version_line)
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(pal.secondary),
                            );
                        });
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(meta.engine_label)
                        .font(FontId::new(10.5, FontFamily::Monospace))
                        .color(accent.gamma_multiply(0.90)),
                );

                let used_h = ui.cursor().min.y - card_body_top;
                ui.add_space((159.0 - used_h).max(12.0));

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
                                "Streaming {} / {} · {}%",
                                format_bytes(*downloaded),
                                format_bytes(*total),
                                pct
                            )
                        } else {
                            format!("Streaming {}...", format_bytes(*downloaded))
                        };
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - 42.0).max(120.0));
                                ui.label(
                                    RichText::new(dl_str)
                                        .font(FontId::new(10.5, FontFamily::Monospace))
                                        .color(pal.secondary),
                                );
                                ui.add_space(6.0);
                                let (bar_rect, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 6.0),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    bar_rect,
                                    CornerRadius::same(3),
                                    pal.widget,
                                );
                                let fill_rect = Rect::from_min_size(
                                    bar_rect.min,
                                    Vec2::new(bar_rect.width() * frac, bar_rect.height()),
                                );
                                ui.painter()
                                    .rect_filled(fill_rect, CornerRadius::same(3), accent);
                            });
                            if ui
                                .add_sized(
                                    [32.0, 32.0],
                                    egui::Button::new(
                                        RichText::new("x")
                                            .font(FontId::new(12.0, FontFamily::Monospace))
                                            .color(pal.text),
                                    )
                                    .fill(pal.widget)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .corner_radius(CornerRadius::same(10)),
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
                                RichText::new("DEPLOYING BINARY...")
                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                    .color(pal.busy),
                            )
                            .fill(pal.widget)
                            .stroke(Stroke::new(1.0_f32, pal.busy.gamma_multiply(0.5)))
                            .corner_radius(CornerRadius::same(10)),
                        );
                    }
                    _ => {
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 34.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                let menu_btn = ui
                                    .scope(|ui| {
                                        ui.spacing_mut().button_padding = Vec2::new(4.0, 4.0);
                                        ui.add_sized(
                                            [34.0, 34.0],
                                            egui::Button::new(
                                                RichText::new("...")
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .color(pal.secondary),
                                            )
                                            .fill(pal.widget)
                                            .stroke(Stroke::new(1.0_f32, pal.border))
                                            .corner_radius(CornerRadius::same(12)),
                                        )
                                    })
                                    .inner;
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

                                let has_2d = id == AppId::LiquidRust
                                    && installed.is_some()
                                    && !matches!(status, AppStatus::UpdateAvailable);
                                if has_2d
                                    && ui
                                        .scope(|ui| {
                                            ui.spacing_mut().button_padding = Vec2::new(6.0, 4.0);
                                            ui.add_sized(
                                                [40.0, 34.0],
                                                egui::Button::new(
                                                    RichText::new("2D")
                                                        .size(11.5)
                                                        .strong()
                                                        .color(pal.text),
                                                )
                                                .fill(pal.widget)
                                                .stroke(Stroke::new(1.0_f32, pal.border))
                                                .corner_radius(CornerRadius::same(12)),
                                            )
                                        })
                                        .inner
                                        .on_hover_text("Launch LiquidRust in 2D planar mode")
                                        .clicked()
                                {
                                    action = Some(CardAction::Launch2D);
                                }

                                let main_w = ui.available_width().max(80.0);
                                match status {
                                    AppStatus::NotInstalled => {
                                        let lbl = if matches!(phase, AppPhase::Checking) {
                                            "SYNCING..."
                                        } else {
                                            "INSTALL LAB"
                                        };
                                        if ui
                                            .add_sized(
                                                [main_w, 34.0],
                                                egui::Button::new(
                                                    RichText::new(lbl)
                                                        .size(12.0)
                                                        .strong()
                                                        .color(pal.cta_fg),
                                                )
                                                .fill(pal.cta_bg)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(12)),
                                            )
                                            .clicked()
                                        {
                                            action = Some(CardAction::InstallOrUpdate);
                                        }
                                    }
                                    AppStatus::UpdateAvailable => {
                                        let ver = release
                                            .as_ref()
                                            .map_or("latest", |r| r.version.as_str());
                                        if ui
                                            .add_sized(
                                                [main_w, 34.0],
                                                egui::Button::new(
                                                    RichText::new(format!("Update v{}", ver))
                                                        .size(12.0)
                                                        .strong()
                                                        .color(Color32::from_rgb(14, 18, 24)),
                                                )
                                                .fill(pal.warn)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(12)),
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
                                                    RichText::new("Retry Sync")
                                                        .size(12.0)
                                                        .strong()
                                                        .color(pal.cta_fg),
                                                )
                                                .fill(pal.err)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(12)),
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
                                                    RichText::new("Launch Lab")
                                                        .size(12.0)
                                                        .strong()
                                                        .color(accent),
                                                )
                                                .fill(accent.gamma_multiply(0.14))
                                                .stroke(Stroke::new(
                                                    1.0_f32,
                                                    accent.gamma_multiply(0.42),
                                                ))
                                                .corner_radius(CornerRadius::same(12)),
                                            )
                                            .clicked()
                                        {
                                            action = Some(CardAction::Launch);
                                        }
                                    }
                                }
                            },
                        );
                    }
                }
            });

        let card_rect = resp.response.rect;
        let hovered = ui.rect_contains_pointer(card_rect);
        paint_glass_sheen(
            ui.painter(),
            card_rect,
            20.0,
            hovered.then_some(accent),
            pal,
            hovered,
        );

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
        let tbl_resp = glass_frame(
            pal.glass_card,
            Color32::TRANSPARENT,
            20,
            Margin::ZERO,
            pal.shadow,
        )
        .show(ui, |ui| {
                let w = ui.available_width();
                Frame::new()
                    .fill(pal.glass_panel)
                    .corner_radius(CornerRadius {
                        nw: 20,
                        ne: 20,
                        sw: 0,
                        se: 0,
                    })
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width((w - 28.0).max(300.0));
                        ui.horizontal(|ui| {
                            table_col_header(ui, pal, "INSTRUMENT", 240.0);
                            table_col_header(ui, pal, "SOLVER / ENGINE", 185.0);
                            table_col_header(ui, pal, "STATUS", 155.0);
                            table_col_header(ui, pal, "LOCAL", 82.0);
                            table_col_header(ui, pal, "LATEST", 82.0);
                            table_col_header(ui, pal, "RELEASED", 102.0);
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
                        [
                            Pos2::new(ui.min_rect().left(), sep_y),
                            Pos2::new(ui.min_rect().left() + w, sep_y),
                        ],
                        Stroke::new(1.0_f32, pal.border),
                    );

                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 11))
                        .show(ui, |ui| {
                            ui.set_width((w - 28.0).max(300.0));
                            ui.horizontal(|ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(240.0, 40.0),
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
                                                RichText::new(meta.discipline)
                                                    .font(FontId::new(9.5, FontFamily::Monospace))
                                                    .color(pal.muted),
                                            );
                                        });
                                    },
                                );

                                ui.allocate_ui_with_layout(
                                    Vec2::new(185.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(meta.engine_label)
                                                .size(11.0)
                                                .color(pal.secondary),
                                        );
                                    },
                                );

                                ui.allocate_ui_with_layout(
                                    Vec2::new(155.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        render_status_badge(ui, pal, status);
                                    },
                                );

                                ui.allocate_ui_with_layout(
                                    Vec2::new(82.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let inst_txt = installed
                                            .as_ref()
                                            .map_or("—", |i| i.version.as_str());
                                        ui.label(
                                            RichText::new(inst_txt)
                                                .font(FontId::new(11.5, FontFamily::Monospace))
                                                .color(pal.text),
                                        );
                                    },
                                );

                                ui.allocate_ui_with_layout(
                                    Vec2::new(82.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let rel_txt = release
                                            .as_ref()
                                            .map_or("—", |r| r.version.as_str());
                                        let rel_col = if status == AppStatus::UpdateAvailable {
                                            pal.warn
                                        } else {
                                            pal.text
                                        };
                                        ui.label(
                                            RichText::new(rel_txt)
                                                .font(FontId::new(11.5, FontFamily::Monospace))
                                                .color(rel_col),
                                        );
                                    },
                                );

                                ui.allocate_ui_with_layout(
                                    Vec2::new(102.0, 40.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let date = release
                                            .as_ref()
                                            .map(|r| format_release_date(&r.published_at))
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or_else(|| "—".to_string());
                                        ui.label(
                                            RichText::new(date).size(11.0).color(pal.muted),
                                        );
                                    },
                                );

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if matches!(phase, AppPhase::Downloading { .. }) {
                                        if ui
                                            .add_sized(
                                                [30.0, 30.0],
                                                egui::Button::new(
                                                    RichText::new("x")
                                                        .font(FontId::new(12.0, FontFamily::Monospace))
                                                        .color(pal.text),
                                                )
                                                .fill(pal.widget)
                                                .stroke(Stroke::new(1.0_f32, pal.border))
                                                .corner_radius(CornerRadius::same(9)),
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
                                                    .color(pal.secondary),
                                            );
                                        }
                                    } else {
                                        let menu_btn = ui.add_sized(
                                            [30.0, 30.0],
                                            egui::Button::new(
                                                RichText::new("...")
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .color(pal.secondary),
                                            )
                                            .fill(pal.widget)
                                            .stroke(Stroke::new(1.0_f32, pal.border))
                                            .corner_radius(CornerRadius::same(9)),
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

                                        let (btn_lbl, fill_col, stroke_col, fg_col) = match status {
                                            AppStatus::NotInstalled => (
                                                "INSTALL",
                                                pal.cta_bg,
                                                pal.glass_edge,
                                                pal.cta_fg,
                                            ),
                                            AppStatus::UpdateAvailable => (
                                                "UPDATE",
                                                pal.warn,
                                                pal.glass_edge,
                                                Color32::from_rgb(14, 18, 24),
                                            ),
                                            AppStatus::Installing => {
                                                ("DEPLOYING", pal.widget, pal.border, pal.busy)
                                            }
                                            AppStatus::Error if installed.is_none() => (
                                                "RETRY",
                                                pal.err,
                                                pal.glass_edge,
                                                pal.cta_fg,
                                            ),
                                            _ => (
                                                "LAUNCH",
                                                accent.gamma_multiply(0.20),
                                                accent.gamma_multiply(0.60),
                                                pal.text,
                                            ),
                                        };
                                        let btn = ui.add_sized(
                                            [96.0, 30.0],
                                            egui::Button::new(
                                                RichText::new(btn_lbl)
                                                    .font(FontId::new(
                                                        10.5,
                                                        FontFamily::Monospace,
                                                    ))
                                                    .strong()
                                                    .color(fg_col),
                                            )
                                            .fill(fill_col)
                                            .stroke(Stroke::new(1.0_f32, stroke_col))
                                            .corner_radius(CornerRadius::same(9)),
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
        paint_glass_sheen(ui.painter(), tbl_resp.response.rect, 20.0, None, pal, false);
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
        let accent = Color32::from_rgb(meta.accent_rgb[0], meta.accent_rgb[1], meta.accent_rgb[2]);
        let installed = app.installed.clone();
        let release = app.release.clone();
        let phase = app.phase.clone();
        let status = app.status();
        let mut open = true;
        let mut pending: Option<CardAction> = None;

        egui::Window::new(format!("{} // Instrument Spec", meta.full_name))
            .order(egui::Order::Foreground)
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(570.0)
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
                        ui.label(
                            RichText::new(meta.full_name)
                                .size(18.0)
                                .strong()
                                .color(pal.text),
                        );
                        ui.label(
                            RichText::new(format!("{} · {}", meta.discipline, meta.engine_label))
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(accent),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.label(RichText::new(meta.description).color(pal.secondary));
                ui.add_space(10.0);

                glass_frame(
                    pal.glass_panel,
                    pal.glass_edge,
                    12,
                    Margin::same(12),
                    pal.shadow,
                )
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
                                    .color(pal.warn),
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
                            ui.label(RichText::new(format!("Error: {}", err)).color(pal.err));
                        }
                    });

                if let Some(rel) = &release {
                    if !rel.notes.is_empty() {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("RELEASE NOTES")
                                .font(FontId::new(10.5, FontFamily::Monospace))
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
                        if ui.button("Launch Lab").clicked() {
                            pending = Some(CardAction::Launch);
                        }
                        if id == AppId::LiquidRust && ui.button("Launch 2D Mode").clicked() {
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
                    } else if ui.button("Install Lab").clicked() {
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

        egui::Window::new("Observatory Settings")
            .order(egui::Order::Foreground)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.label(RichText::new("Studio Theme").strong());
                ui.horizontal_wrapped(|ui| {
                    for (mode, lbl) in [
                        (ThemeMode::Obsidian, "Obsidian Dark"),
                        (ThemeMode::Blueprint, "CERN Blueprint"),
                        (ThemeMode::Paper, "Solar Paper"),
                        (ThemeMode::System, "System"),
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
                            .desired_width(300.0),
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
                if ui
                    .checkbox(
                        &mut self.state.settings.auto_update_launcher,
                        "Auto-update launcher in background",
                    )
                    .changed()
                {
                    changed = true;
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.label(RichText::new("Launcher Self-Update").strong());
                let pkg_kind = if is_running_appimage() {
                    "AppImage"
                } else {
                    "Binary"
                };
                ui.label(format!("Current: v{} ({})", LAUNCHER_VERSION, pkg_kind));
                if let Ok((target, _)) = resolve_self_target() {
                    ui.label(
                        RichText::new(format!("Target: {}", shorten_home(&target)))
                            .small()
                            .weak(),
                    );
                }
                if !self_update_writable() {
                    ui.label(
                        RichText::new("Install location is read-only for self-update")
                            .small()
                            .weak(),
                    );
                }
                ui.add_space(4.0);
                let self_phase = self.self_update.clone();
                let mut self_action: Option<SelfModalAction> = None;
                ui.horizontal(|ui| match &self_phase {
                    SelfUpdatePhase::Idle => {
                        if ui.button("Check Launcher Update").clicked() {
                            self_action = Some(SelfModalAction::Check);
                        }
                    }
                    SelfUpdatePhase::Checking => {
                        ui.label("Checking launcher releases...");
                    }
                    SelfUpdatePhase::UpToDate(v) => {
                        ui.label(format!("Up to date (v{})", v));
                        if ui.button("Recheck").clicked() {
                            self_action = Some(SelfModalAction::Check);
                        }
                    }
                    SelfUpdatePhase::Available(rel) => {
                        ui.label(format!("Available: v{}", rel.version));
                        if self_update_writable() {
                            if ui.button("Update & Restart").clicked() {
                                self_action = Some(SelfModalAction::Apply(Box::new(rel.clone())));
                            }
                        } else if ui.button("Open Release").clicked() {
                            open_url_or_folder(&rel.html_url);
                        }
                    }
                    SelfUpdatePhase::Downloading {
                        downloaded, total, ..
                    } => {
                        let total_str = if *total > 0 {
                            format_bytes(*total)
                        } else {
                            "...".to_string()
                        };
                        ui.label(format!(
                            "Downloading: {} / {}",
                            format_bytes(*downloaded),
                            total_str
                        ));
                        if ui.button("Cancel").clicked() {
                            self_action = Some(SelfModalAction::Cancel);
                        }
                    }
                    SelfUpdatePhase::Ready { version, target } => {
                        ui.label(format!("Staged: v{}", version));
                        if ui.button("Restart Now").clicked() {
                            self_action = Some(SelfModalAction::Restart(target.clone()));
                        }
                    }
                    SelfUpdatePhase::Error(e) => {
                        ui.label(format!("Error: {}", e));
                        if ui.button("Retry").clicked() {
                            self_action = Some(SelfModalAction::Check);
                        }
                    }
                });
                if let Some(act) = self_action {
                    match act {
                        SelfModalAction::Check => self.spawn_self_check(ctx),
                        SelfModalAction::Apply(rel) => self.spawn_self_apply(*rel, true, ctx),
                        SelfModalAction::Cancel => self.cancel_self_update(),
                        SelfModalAction::Restart(target) => self.trigger_self_restart(&target, ctx),
                    }
                }
            });

        self.show_settings = open;
        if changed {
            self.rescan_apps();
        }
    }
}

enum SelfModalAction {
    Check,
    Apply(Box<ReleaseInfo>),
    Cancel,
    Restart(PathBuf),
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        if !self.initial_check_triggered {
            self.initial_check_triggered = true;
            if self.state.settings.auto_check_on_start {
                self.spawn_check_all(ctx);
                self.spawn_self_check(ctx);
            }
        }

        let resolved = self.resolve_theme(ctx);
        let pal = Palette::for_theme(resolved);
        apply_physics_visuals(ctx, &pal);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(pal.canvas).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                paint_physics_backdrop(ui.painter(), ui.max_rect(), &pal);
                let ids = self.visible_app_ids();
                let content_w = glass_content_width(ctx.screen_rect().width());
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(78.0);
                    ui.vertical_centered(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(content_w, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                self.render_self_update_banner(ui, ctx, &pal);
                                self.render_toolbar(ui, ctx, &pal);
                                ui.add_space(18.0);
                                match self.state.settings.view {
                                    ViewMode::Grid => self.render_grid(ui, ctx, &pal, &ids),
                                    ViewMode::Table => self.render_table(ui, ctx, &pal, &ids),
                                }
                            },
                        );
                    });
                    ui.add_space(72.0);
                });
            });

        self.render_top_bar(ctx, &pal);
        self.render_footer(ctx, &pal);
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

fn glass_frame(
    fill: Color32,
    border: Color32,
    radius: u8,
    margin: Margin,
    shadow_color: Color32,
) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(radius))
        .shadow(Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: shadow_color,
        })
        .inner_margin(margin)
}

fn paint_caustic_orb(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    color: Color32,
    peak_alpha: u8,
) {
    if !radius.is_finite() || radius <= 2.0 || peak_alpha == 0 {
        return;
    }
    const SEGMENTS: u32 = 40;
    let mid_alpha = ((peak_alpha as f32) * 0.36).round() as u8;
    let c0 = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), peak_alpha);
    let c1 = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), mid_alpha);
    let c2 = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 0);

    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, c0);
    for i in 0..SEGMENTS {
        let angle = (i as f32 / SEGMENTS as f32) * TAU;
        let (sa, ca) = angle.sin_cos();
        mesh.colored_vertex(
            Pos2::new(center.x + radius * 0.45 * ca, center.y + radius * 0.45 * sa),
            c1,
        );
        mesh.colored_vertex(Pos2::new(center.x + radius * ca, center.y + radius * sa), c2);
    }
    for i in 0..SEGMENTS {
        let next = (i + 1) % SEGMENTS;
        let m0 = 1 + i * 2;
        let o0 = m0 + 1;
        let m1 = 1 + next * 2;
        let o1 = m1 + 1;
        mesh.add_triangle(0, m0, m1);
        mesh.add_triangle(m0, o0, o1);
        mesh.add_triangle(m0, o1, m1);
    }
    painter.add(mesh);
}

fn rounded_rect_points(rect: Rect, radius: f32) -> Vec<Pos2> {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    if r <= 0.5 {
        return vec![
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
    }
    const SEG: usize = 7;
    let pi = TAU * 0.5;
    let half_pi = TAU * 0.25;
    let corners = [
        (Pos2::new(rect.min.x + r, rect.min.y + r), pi, pi + half_pi),
        (Pos2::new(rect.max.x - r, rect.min.y + r), -half_pi, 0.0),
        (Pos2::new(rect.max.x - r, rect.max.y - r), 0.0, half_pi),
        (Pos2::new(rect.min.x + r, rect.max.y - r), half_pi, pi),
    ];
    let mut pts = Vec::with_capacity(corners.len() * (SEG + 1));
    for (c, a0, a1) in corners {
        for s in 0..=SEG {
            let t = s as f32 / SEG as f32;
            let a = a0 + (a1 - a0) * t;
            let (sa, ca) = a.sin_cos();
            pts.push(Pos2::new(c.x + r * ca, c.y + r * sa));
        }
    }
    pts
}

fn glass_content_width(screen_w: f32) -> f32 {
    (screen_w - 36.0).clamp(320.0, 1396.0)
}

fn paint_glass_sheen(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    accent: Option<Color32>,
    pal: &Palette,
    hovered: bool,
) {
    if rect.width() < 20.0 || rect.height() < 12.0 {
        return;
    }
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    let outer = rounded_rect_points(rect.shrink(0.4), (radius - 0.4).max(0.0));
    let inner_rim = rounded_rect_points(rect.shrink(1.5), (radius - 1.5).max(0.0));
    let center = rect.center();
    let n = outer.len() as u32;

    // Clipped pixel-bounded corner specular refraction (gentle top-right + subtle top-left).
    let spec = pal.glass_specular;
    let base_spec_a = spec.a() as f32 * if hovered { 1.45 } else { 1.0 };
    let zero_spec = Color32::from_rgba_unmultiplied(spec.r(), spec.g(), spec.b(), 0);
    let sx = (64.0 / (w * 0.5)).clamp(0.06, 0.44);
    let sy = (48.0 / (h * 0.5)).clamp(0.18, 0.44);
    let mut wash = egui::Mesh::default();
    for p in &outer {
        let nx = ((p.x - rect.min.x) / w).clamp(0.0, 1.0);
        let ny = ((p.y - rect.min.y) / h).clamp(0.0, 1.0);
        let top = (1.0 - ny * 1.8).max(0.0).powf(1.6);
        let tr = nx.powf(2.4) * (1.0 - ny * 1.35).max(0.0).powf(1.5);
        let tl = (1.0 - nx).powf(2.8) * (1.0 - ny * 1.55).max(0.0).powf(1.6);
        let intensity = (tr * 0.90 + tl * 0.42 + top * 0.10).min(1.0);
        let a = (base_spec_a * intensity).clamp(0.0, 64.0).round() as u8;
        let p_in = Pos2::new(p.x + (center.x - p.x) * sx, p.y + (center.y - p.y) * sy);
        wash.colored_vertex(*p, Color32::from_rgba_unmultiplied(spec.r(), spec.g(), spec.b(), a));
        wash.colored_vertex(p_in, zero_spec);
    }
    for i in 0..n {
        let next = (i + 1) % n;
        let o0 = i * 2;
        let i0 = o0 + 1;
        let o1 = next * 2;
        let i1 = o1 + 1;
        wash.add_triangle(o0, o1, i1);
        wash.add_triangle(o0, i1, i0);
    }
    painter.add(wash);

    // Directional Fresnel glass rim bright along top corners, faint along bottom.
    let rim_col = if hovered {
        accent.map_or(pal.glass_edge, |c| {
            Color32::from_rgba_unmultiplied(
                ((pal.glass_edge.r() as u16 + c.r() as u16) / 2) as u8,
                ((pal.glass_edge.g() as u16 + c.g() as u16) / 2) as u8,
                ((pal.glass_edge.b() as u16 + c.b() as u16) / 2) as u8,
                pal.glass_edge.a(),
            )
        })
    } else {
        pal.glass_edge
    };
    let rim_base_a = rim_col.a() as f32 * if hovered { 1.40 } else { 1.0 };
    let mut rim = egui::Mesh::default();
    for (po, pi) in outer.iter().zip(inner_rim.iter()) {
        let nx = ((po.x - rect.min.x) / w).clamp(0.0, 1.0);
        let ny = ((po.y - rect.min.y) / h).clamp(0.0, 1.0);
        let top_band = (1.0 - ny).powf(1.85);
        let corner_lift = (nx.powf(2.0) * 0.55 + (1.0 - nx).powf(2.2) * 0.40) * (1.0 - ny * 0.85);
        let bottom_faint = 0.16;
        let f = (bottom_faint + top_band * 0.48 + corner_lift * 0.50).min(1.0);
        let ao = (rim_base_a * f).clamp(0.0, 160.0).round() as u8;
        let ai = (ao as f32 * 0.15).round() as u8;
        rim.colored_vertex(
            *po,
            Color32::from_rgba_unmultiplied(rim_col.r(), rim_col.g(), rim_col.b(), ao),
        );
        rim.colored_vertex(
            *pi,
            Color32::from_rgba_unmultiplied(rim_col.r(), rim_col.g(), rim_col.b(), ai),
        );
    }
    for i in 0..n {
        let next = (i + 1) % n;
        let o0 = i * 2;
        let i0 = o0 + 1;
        let o1 = next * 2;
        let i1 = o1 + 1;
        rim.add_triangle(o0, o1, i1);
        rim.add_triangle(o0, i1, i0);
    }
    painter.add(rim);

    if hovered {
        if let Some(col) = accent {
            painter.rect_stroke(
                rect,
                CornerRadius::same(radius.clamp(0.0, 255.0) as u8),
                Stroke::new(1.1_f32, col.gamma_multiply(0.50)),
                StrokeKind::Inside,
            );
        }
    }
}

fn apply_physics_visuals(ctx: &egui::Context, pal: &Palette) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(7.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 6.0,
        handle_min_length: 22.0,
        ..Default::default()
    };

    let mut v = if pal.theme.is_dark() {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let modal_fill = Color32::from_rgba_unmultiplied(pal.panel.r(), pal.panel.g(), pal.panel.b(), 236);
    v.dark_mode = pal.theme.is_dark();
    v.panel_fill = pal.glass_panel;
    v.window_fill = modal_fill;
    v.extreme_bg_color = pal.canvas;
    v.faint_bg_color = pal.glass_card;
    v.window_corner_radius = CornerRadius::same(16);
    v.menu_corner_radius = CornerRadius::same(12);
    v.window_stroke = Stroke::new(1.0_f32, pal.glass_edge);
    v.window_shadow = Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: pal.shadow,
    };

    let r = CornerRadius::same(12);
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.noninteractive.bg_fill = pal.glass_card;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.secondary);

    v.widgets.inactive.corner_radius = r;
    v.widgets.inactive.bg_fill = pal.widget;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text);

    v.widgets.hovered.corner_radius = r;
    v.widgets.hovered.bg_fill = pal.widget_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.glass_edge);
    v.widgets.hovered.fg_stroke = Stroke::new(1.2_f32, pal.text);

    v.widgets.active.corner_radius = r;
    v.widgets.active.bg_fill = pal.widget_hover;
    v.widgets.active.bg_stroke = Stroke::new(1.2_f32, pal.accent);

    v.widgets.open.corner_radius = r;
    v.widgets.open.bg_fill = pal.widget_hover;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, pal.glass_edge);

    v.selection.bg_fill = pal.accent.gamma_multiply(0.28);
    v.selection.stroke = Stroke::new(1.1_f32, pal.accent);
    v.hyperlink_color = pal.accent;

    style.visuals = v;
    ctx.set_style(style);
}

fn paint_physics_backdrop(painter: &egui::Painter, rect: Rect, pal: &Palette) {
    let w = rect.width();
    let h = rect.height();
    let scale = w.min(h);
    let peak = if pal.theme.is_dark() { 11 } else { 22 };
    paint_caustic_orb(
        painter,
        Pos2::new(rect.min.x + w * 0.14, rect.min.y + h * 0.14),
        scale * 0.90,
        pal.aura_a,
        peak,
    );
    paint_caustic_orb(
        painter,
        Pos2::new(rect.min.x + w * 0.86, rect.min.y + h * 0.22),
        scale * 0.85,
        pal.aura_b,
        peak.saturating_sub(2),
    );
    paint_caustic_orb(
        painter,
        Pos2::new(rect.min.x + w * 0.50, rect.min.y + h * 0.92),
        scale * 0.95,
        pal.aura_c,
        peak.saturating_sub(3),
    );
}

fn paint_physics_emblem(painter: &egui::Painter, rect: Rect, accent: Color32, core: Color32) {
    let c = rect.center();
    let rx = rect.width() * 0.44;
    let ry = rect.height() * 0.18;
    for angle in [0.45_f32, -0.45_f32, 1.57_f32] {
        let (sa, ca) = angle.sin_cos();
        let mut pts = Vec::with_capacity(25);
        for i in 0..=24 {
            let t = (i as f32 / 24.0) * TAU;
            let px = rx * t.cos();
            let py = ry * t.sin();
            pts.push(Pos2::new(c.x + px * ca - py * sa, c.y + px * sa + py * ca));
        }
        painter.add(egui::Shape::line(
            pts,
            Stroke::new(1.3_f32, accent.gamma_multiply(0.85)),
        ));
    }
    painter.circle_filled(c, 3.2_f32, core);
}

fn render_status_badge(ui: &mut egui::Ui, pal: &Palette, status: AppStatus) {
    let (dot, label, dot_color, label_color) = match status {
        AppStatus::UpToDate => ("●", "Operational", pal.ok, pal.secondary),
        AppStatus::UpdateAvailable => ("●", "Update Ready", pal.warn, pal.warn),
        AppStatus::NotInstalled => ("○", "Available", pal.info, pal.secondary),
        AppStatus::Downloading => ("◌", "Streaming", pal.busy, pal.busy),
        AppStatus::Installing => ("◌", "Deploying", pal.busy, pal.busy),
        AppStatus::Error => ("▲", "Sync Error", pal.err, pal.err),
    };
    Frame::new()
        .fill(pal.widget)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(
                    RichText::new(dot)
                        .font(FontId::new(9.5, FontFamily::Monospace))
                        .color(dot_color),
                );
                ui.label(
                    RichText::new(label)
                        .font(FontId::new(10.5, FontFamily::Proportional))
                        .color(label_color),
                );
            });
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
            format!("v{} → v{}{}", inst.version, rel.version, date_suffix)
        }
        (Some(inst), Some(rel)) => {
            let ver = if compare_versions(&inst.version, &rel.version) == Ordering::Greater {
                &inst.version
            } else {
                &rel.version
            };
            format!("v{}{}", ver, date_suffix)
        }
        (Some(inst), None) => {
            let extra = if matches!(phase, AppPhase::Checking) {
                " · syncing..."
            } else {
                ""
            };
            format!("v{}{}", inst.version, extra)
        }
        (None, Some(rel)) => format!("v{}{}", rel.version, date_suffix),
        (None, None) => {
            if matches!(phase, AppPhase::Checking) {
                "Querying release...".to_string()
            } else {
                "Offline".to_string()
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
    if ui.button("Instrument Details & Notes").clicked() {
        *action = Some(CardAction::OpenDetails);
        ui.close_menu();
    }
    if installed.is_some() {
        if ui.button("Launch Lab").clicked() {
            *action = Some(CardAction::Launch);
            ui.close_menu();
        }
        if id == AppId::LiquidRust && ui.button("Launch 2D Mode").clicked() {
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

fn grid_column_count(avail: f32, gap: f32) -> usize {
    const MIN_CARD_WIDTH: f32 = 335.0;
    if !avail.is_finite() || avail <= MIN_CARD_WIDTH {
        return 1;
    }
    (((avail + gap) / (MIN_CARD_WIDTH + gap)).floor() as usize).max(1)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SyncButtonMode {
    Sync,
    Syncing,
    UpdateAndRestart,
    Updating,
}

fn sync_button_mode(
    self_update: &SelfUpdatePhase,
    self_writable: bool,
    self_restart_after: bool,
    apps_checking: bool,
) -> SyncButtonMode {
    match self_update {
        SelfUpdatePhase::Available(_) if self_writable => SyncButtonMode::UpdateAndRestart,
        SelfUpdatePhase::Downloading { .. } => {
            if self_restart_after {
                SyncButtonMode::Updating
            } else {
                SyncButtonMode::UpdateAndRestart
            }
        }
        SelfUpdatePhase::Ready { .. } => SyncButtonMode::UpdateAndRestart,
        SelfUpdatePhase::Checking => SyncButtonMode::Syncing,
        _ if apps_checking => SyncButtonMode::Syncing,
        _ => SyncButtonMode::Sync,
    }
}

fn shorten_home(path: &Path) -> String {
    let home = home_dir();
    if let Ok(rel) = path.strip_prefix(&home) {
        format!("~/{}", rel.display()).to_ascii_uppercase()
    } else {
        path.display().to_string().to_ascii_uppercase()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_physics_visuals, grid_column_count, sync_button_mode, AppPhase, AppRuntime,
        LauncherApp, Palette, ResolvedTheme, SelfUpdatePhase, SyncButtonMode,
    };
    use crate::catalog::AppId;
    use crate::installer::DetectedInstall;
    use crate::release::ReleaseInfo;
    use crate::state::{FilterTab, InstallKind, LauncherState};
    use eframe::egui::{self, Frame, Margin};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::mpsc;

    fn sample_release() -> ReleaseInfo {
        ReleaseInfo {
            tag_name: "v0.5.0".to_string(),
            version: "0.5.0".to_string(),
            title: "v0.5.0".to_string(),
            notes: String::new(),
            published_at: String::new(),
            html_url: String::new(),
            asset_name: "Physim_Launcher-0.5.0-x86_64.AppImage".to_string(),
            download_url: String::new(),
            asset_size: 1024,
            expected_sha256: None,
            source_label: "GitHub".to_string(),
        }
    }

    #[test]
    fn grid_columns_scale_with_available_width() {
        let gap = 14.0;
        assert_eq!(grid_column_count(0.0, gap), 1);
        assert_eq!(grid_column_count(f32::NAN, gap), 1);
        assert_eq!(grid_column_count(650.0, gap), 1);
        assert_eq!(grid_column_count(684.0, gap), 2);
        assert_eq!(grid_column_count(1044.0, gap), 3);
        assert_eq!(grid_column_count(1382.0, gap), 4);
        assert_eq!(grid_column_count(1731.0, gap), 5);
        assert_eq!(grid_column_count(2080.0, gap), 6);
        assert_eq!(grid_column_count(2429.0, gap), 7);

        let tight_gap = 12.0;
        for w in [720.0_f32, 1080.0, 1440.0, 1956.0, 2520.0] {
            let cols = grid_column_count(w, tight_gap);
            let card_w = ((w - tight_gap * (cols as f32 - 1.0)) / cols as f32).floor();
            assert!(
                card_w * cols as f32 + tight_gap * (cols as f32 - 1.0) <= w,
                "overflow at w={w}: cols={cols}, card_w={card_w}"
            );
        }
    }

    #[test]
    fn rendered_cards_stay_within_viewport_width() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);

        let (tx, rx) = mpsc::channel();
        let mut apps = HashMap::new();
        for id in AppId::ALL {
            apps.insert(
                id,
                AppRuntime {
                    meta: id.meta(),
                    installed: Some(DetectedInstall {
                        version: "1.0.0".to_string(),
                        path: PathBuf::from("/tmp/app"),
                        kind: InstallKind::Binary,
                        writable: true,
                        sha256_verified: true,
                        shadowed_paths: Vec::new(),
                    }),
                    release: None,
                    phase: AppPhase::Idle,
                    cancel: None,
                    icon: None,
                },
            );
        }

        let mut app = LauncherApp {
            state: LauncherState::default(),
            apps,
            tx,
            rx,
            filter: FilterTab::All,
            search: String::new(),
            details_app: None,
            show_settings: false,
            install_dir_input: String::new(),
            banner_message: None,
            initial_check_triggered: true,
            self_update: SelfUpdatePhase::Idle,
            self_cancel: None,
            self_restart_after: false,
            self_banner_dismissed: false,
        };

        let pal = Palette::for_theme(ResolvedTheme::Obsidian);
        apply_physics_visuals(&ctx, &pal);

        for vp_w in [1080.0_f32, 1440.0, 1920.0, 2000.0, 2560.0] {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(vp_w, 1250.0),
                )),
                ..Default::default()
            };
            let mut panel_right = 0.0_f32;
            let mut content_right = 0.0_f32;
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::new().fill(pal.canvas).inner_margin(Margin::same(18)))
                    .show(ctx, |ui| {
                        panel_right = ui.max_rect().max.x;
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            app.render_grid(ui, ctx, &pal, &AppId::ALL);
                            content_right = ui.min_rect().max.x;
                        });
                    });
            });
            assert!(
                content_right <= panel_right + 0.5,
                "cards overflowed viewport at vp_w={vp_w}: content_right={content_right}, panel_right={panel_right}"
            );
        }
    }

    #[test]
    fn sync_button_switches_to_update_and_restart_when_launcher_has_update() {
        let rel = sample_release();
        assert_eq!(
            sync_button_mode(&SelfUpdatePhase::Idle, true, false, false),
            SyncButtonMode::Sync
        );
        assert_eq!(
            sync_button_mode(&SelfUpdatePhase::Checking, true, false, false),
            SyncButtonMode::Syncing
        );
        assert_eq!(
            sync_button_mode(&SelfUpdatePhase::Idle, true, false, true),
            SyncButtonMode::Syncing
        );
        assert_eq!(
            sync_button_mode(&SelfUpdatePhase::Available(rel.clone()), true, false, false),
            SyncButtonMode::UpdateAndRestart
        );
        assert_eq!(
            sync_button_mode(&SelfUpdatePhase::Available(rel.clone()), false, false, false),
            SyncButtonMode::Sync
        );
        assert_eq!(
            sync_button_mode(
                &SelfUpdatePhase::Downloading {
                    release: rel.clone(),
                    downloaded: 500,
                    total: 1000,
                },
                true,
                false,
                false,
            ),
            SyncButtonMode::UpdateAndRestart
        );
        assert_eq!(
            sync_button_mode(
                &SelfUpdatePhase::Downloading {
                    release: rel,
                    downloaded: 500,
                    total: 1000,
                },
                true,
                true,
                false,
            ),
            SyncButtonMode::Updating
        );
        assert_eq!(
            sync_button_mode(
                &SelfUpdatePhase::Ready {
                    version: "0.5.0".to_string(),
                    target: PathBuf::from("/tmp/launcher"),
                },
                true,
                false,
                false,
            ),
            SyncButtonMode::UpdateAndRestart
        );
    }
}
