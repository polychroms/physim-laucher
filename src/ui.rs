use crate::catalog::{
    compare_versions, format_bytes, format_release_date, format_relative_age, AppId, AppMeta,
};
use crate::installer::{
    apply_launcher_update, detect_app, install_release, is_executable_file, is_running_appimage,
    launch_app_with_exit, open_url_or_folder, resolve_self_target, restart_self,
    self_update_writable, uninstall_app, DetectedInstall,
};
use crate::release::{
    download_and_verify, fetch_changelog, fetch_launcher_release,
    fetch_latest_release_with_variant, ChangelogEntry, ReleaseInfo, LAUNCHER_GITHUB_REPO,
    LAUNCHER_VERSION,
};
use crate::state::{
    default_install_dir, home_dir, load_state, now_epoch_secs, save_state, ChimSimVariant,
    InstallKind, InstallRecord, LauncherState, SortOrder, ThemeMode, ViewMode,
};
use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, CursorIcon, FontData, FontDefinitions,
    FontFamily, FontId, Frame, Id, Layout, Margin, Modal, PopupCloseBehavior, Pos2, Rect, Response,
    RichText, Sense, Shadow, Stroke, StrokeKind, TextEdit, TextureHandle, TextureOptions, Vec2,
    Visuals,
};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROGRESS_THROTTLE: Duration = Duration::from_millis(65);
const FONT_MEDIUM: &str = "medium";
const FONT_SEMIBOLD: &str = "semibold";
const MAX_CONTENT_WIDTH: f32 = 1380.0;
const CARD_HEIGHT: f32 = 202.0;
const CARD_GAP: f32 = 12.0;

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AppStatus {
    UpToDate,
    UpdateAvailable,
    NotInstalled,
    Downloading,
    Installing,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SyncButtonMode {
    Sync,
    Syncing,
    UpdateAndRestart,
    Updating,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FilterTab {
    All,
    Installed,
    Updates,
    Available,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ActiveModal {
    Details(AppId),
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CardAction {
    Launch,
    InstallOrUpdate,
    Check,
    Cancel,
    Uninstall,
    OpenDetails,
    SetChimSimVariant(ChimSimVariant),
}

enum WorkerEvent {
    CheckFinished {
        id: AppId,
        result: Result<ReleaseInfo, String>,
    },
    ChangelogFinished {
        id: AppId,
        result: Result<Vec<ChangelogEntry>, String>,
    },
    DownloadProgress {
        id: AppId,
        downloaded: u64,
        total: u64,
    },
    Installing {
        id: AppId,
    },
    InstallFinished {
        id: AppId,
        release: ReleaseInfo,
        result: Result<InstallRecord, String>,
    },
    AppExited {
        id: AppId,
        expected_banner: String,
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

#[derive(Clone, Debug)]
struct Banner {
    message: String,
    is_error: bool,
}

enum ChangelogState {
    Idle,
    Loading,
    Loaded(Vec<ChangelogEntry>),
    Error(String),
}

struct AppRuntime {
    meta: &'static AppMeta,
    installed: Option<DetectedInstall>,
    release: Option<ReleaseInfo>,
    changelog: ChangelogState,
    phase: AppPhase,
    cancel: Option<Arc<AtomicBool>>,
    running_count: usize,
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

    fn has_variant_mismatch(&self, chimsim_variant: ChimSimVariant) -> bool {
        self.meta.id == AppId::ChimSim
            && self
                .installed
                .as_ref()
                .and_then(|i| i.variant)
                .is_some_and(|v| v != chimsim_variant)
    }

    fn is_busy(&self) -> bool {
        matches!(
            self.phase,
            AppPhase::Checking | AppPhase::Downloading { .. } | AppPhase::Installing
        )
    }

    fn is_running(&self) -> bool {
        self.running_count > 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ResolvedTheme {
    Obsidian,
    Blueprint,
    Paper,
}

impl ResolvedTheme {
    fn label(self) -> &'static str {
        match self {
            Self::Obsidian => "OBSIDIAN",
            Self::Blueprint => "BLUEPRINT",
            Self::Paper => "PAPER",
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

#[derive(Clone, Copy)]
struct Palette {
    theme: ResolvedTheme,
    bg_canvas: Color32,
    bg_bar: Color32,
    bg_surface: Color32,
    bg_surface_hover: Color32,
    bg_inset: Color32,
    bg_control: Color32,
    bg_control_hover: Color32,
    bg_control_active: Color32,
    border_subtle: Color32,
    border: Color32,
    border_strong: Color32,
    grid_minor: Color32,
    grid_major: Color32,
    text_primary: Color32,
    text_secondary: Color32,
    text_muted: Color32,
    primary: Color32,
    primary_hover: Color32,
    primary_fg: Color32,
    ok: Color32,
    warn: Color32,
    warn_hover: Color32,
    warn_fg: Color32,
    info: Color32,
    busy: Color32,
    err: Color32,
    scrim: Color32,
}

impl Palette {
    fn for_theme(theme: ResolvedTheme) -> Self {
        match theme {
            ResolvedTheme::Obsidian => Self {
                theme,
                bg_canvas: Color32::from_rgb(9, 12, 18),
                bg_bar: Color32::from_rgb(13, 17, 26),
                bg_surface: Color32::from_rgb(18, 24, 36),
                bg_surface_hover: Color32::from_rgb(23, 31, 46),
                bg_inset: Color32::from_rgb(12, 16, 25),
                bg_control: Color32::from_rgb(24, 32, 47),
                bg_control_hover: Color32::from_rgb(33, 44, 65),
                bg_control_active: Color32::from_rgb(42, 56, 82),
                border_subtle: Color32::from_rgb(30, 39, 56),
                border: Color32::from_rgb(38, 49, 70),
                border_strong: Color32::from_rgb(56, 74, 106),
                grid_minor: Color32::from_rgba_unmultiplied(56, 189, 248, 10),
                grid_major: Color32::from_rgba_unmultiplied(56, 189, 248, 22),
                text_primary: Color32::from_rgb(232, 240, 250),
                text_secondary: Color32::from_rgb(168, 184, 208),
                text_muted: Color32::from_rgb(112, 130, 158),
                primary: Color32::from_rgb(56, 189, 248),
                primary_hover: Color32::from_rgb(14, 165, 233),
                primary_fg: Color32::from_rgb(7, 13, 22),
                ok: Color32::from_rgb(52, 211, 153),
                warn: Color32::from_rgb(251, 191, 36),
                warn_hover: Color32::from_rgb(245, 158, 11),
                warn_fg: Color32::from_rgb(14, 18, 24),
                info: Color32::from_rgb(56, 189, 248),
                busy: Color32::from_rgb(167, 139, 250),
                err: Color32::from_rgb(248, 113, 113),
                scrim: Color32::from_black_alpha(150),
            },
            ResolvedTheme::Blueprint => Self {
                theme,
                bg_canvas: Color32::from_rgb(7, 19, 38),
                bg_bar: Color32::from_rgb(10, 24, 46),
                bg_surface: Color32::from_rgb(14, 33, 61),
                bg_surface_hover: Color32::from_rgb(18, 41, 74),
                bg_inset: Color32::from_rgb(9, 22, 42),
                bg_control: Color32::from_rgb(20, 44, 79),
                bg_control_hover: Color32::from_rgb(29, 60, 104),
                bg_control_active: Color32::from_rgb(38, 76, 128),
                border_subtle: Color32::from_rgb(28, 54, 92),
                border: Color32::from_rgb(38, 72, 118),
                border_strong: Color32::from_rgb(64, 116, 178),
                grid_minor: Color32::from_rgba_unmultiplied(125, 211, 252, 16),
                grid_major: Color32::from_rgba_unmultiplied(125, 211, 252, 34),
                text_primary: Color32::from_rgb(224, 242, 254),
                text_secondary: Color32::from_rgb(165, 204, 240),
                text_muted: Color32::from_rgb(114, 156, 204),
                primary: Color32::from_rgb(56, 189, 248),
                primary_hover: Color32::from_rgb(14, 165, 233),
                primary_fg: Color32::from_rgb(6, 18, 34),
                ok: Color32::from_rgb(52, 211, 153),
                warn: Color32::from_rgb(251, 191, 36),
                warn_hover: Color32::from_rgb(245, 158, 11),
                warn_fg: Color32::from_rgb(14, 18, 24),
                info: Color32::from_rgb(125, 211, 252),
                busy: Color32::from_rgb(192, 132, 252),
                err: Color32::from_rgb(251, 113, 133),
                scrim: Color32::from_black_alpha(155),
            },
            ResolvedTheme::Paper => Self {
                theme,
                bg_canvas: Color32::from_rgb(243, 246, 251),
                bg_bar: Color32::from_rgb(235, 240, 248),
                bg_surface: Color32::from_rgb(255, 255, 255),
                bg_surface_hover: Color32::from_rgb(248, 251, 255),
                bg_inset: Color32::from_rgb(238, 242, 249),
                bg_control: Color32::from_rgb(236, 241, 249),
                bg_control_hover: Color32::from_rgb(222, 234, 252),
                bg_control_active: Color32::from_rgb(206, 224, 250),
                border_subtle: Color32::from_rgb(222, 230, 242),
                border: Color32::from_rgb(206, 216, 230),
                border_strong: Color32::from_rgb(148, 173, 206),
                grid_minor: Color32::from_rgba_unmultiplied(37, 99, 235, 11),
                grid_major: Color32::from_rgba_unmultiplied(37, 99, 235, 22),
                text_primary: Color32::from_rgb(20, 29, 44),
                text_secondary: Color32::from_rgb(66, 82, 108),
                text_muted: Color32::from_rgb(98, 114, 138),
                primary: Color32::from_rgb(2, 132, 199),
                primary_hover: Color32::from_rgb(3, 105, 161),
                primary_fg: Color32::from_rgb(255, 255, 255),
                ok: Color32::from_rgb(5, 150, 105),
                warn: Color32::from_rgb(217, 119, 6),
                warn_hover: Color32::from_rgb(180, 83, 9),
                warn_fg: Color32::from_rgb(255, 255, 255),
                info: Color32::from_rgb(2, 132, 199),
                busy: Color32::from_rgb(124, 58, 237),
                err: Color32::from_rgb(220, 38, 38),
                scrim: Color32::from_black_alpha(95),
            },
        }
    }

    fn tint(&self, color: Color32, alpha: u8) -> Color32 {
        let [r, g, b, _] = color.to_srgba_unmultiplied();
        Color32::from_rgba_unmultiplied(r, g, b, alpha)
    }

    fn blend(&self, base: Color32, over: Color32, t: f32) -> Color32 {
        let [br, bg, bb, _] = base.to_srgba_unmultiplied();
        let [or, og, ob, _] = over.to_srgba_unmultiplied();
        let lerp = |a: u8, b: u8| ((a as f32) * (1.0 - t) + (b as f32) * t).round() as u8;
        Color32::from_rgb(lerp(br, or), lerp(bg, og), lerp(bb, ob))
    }

    fn app_accent(&self, rgb: [u8; 3]) -> Color32 {
        let raw = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
        if self.theme.is_dark() {
            raw
        } else {
            // Slightly deepen bright pastels so text & borders stay crisp on Paper theme.
            self.blend(raw, Color32::from_rgb(15, 23, 42), 0.18)
        }
    }
}

#[derive(Clone, Copy)]
enum BtnTone {
    Primary,
    Secondary,
    Warn,
    Accent(Color32),
    DangerSubtle,
    Ghost,
}

#[derive(Clone, Copy)]
enum VectorIcon {
    Sync,
    Settings,
    Search,
    Grid,
    Table,
    Theme,
    More,
    ChevronDown,
    External,
    Close,
    Check,
    Play,
    Download,
}

struct DirPreset {
    label: &'static str,
    path: PathBuf,
}

pub struct LauncherApp {
    state: LauncherState,
    apps: HashMap<AppId, AppRuntime>,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
    filter: FilterTab,
    search: String,
    modal: Option<ActiveModal>,
    install_dir_input: String,
    banner: Option<Banner>,
    initial_check_triggered: bool,
    self_update: SelfUpdatePhase,
    self_cancel: Option<Arc<AtomicBool>>,
    self_restart_after: bool,
    self_banner_dismissed: bool,
    last_applied_theme: Option<ResolvedTheme>,
}

impl LauncherApp {
    pub fn new(ctx: &egui::Context) -> Self {
        configure_fonts(ctx);

        let mut state = load_state();
        let mut apps = HashMap::new();
        for id in AppId::ALL {
            let meta = id.meta();
            let installed = detect_app(meta, &mut state);
            let icon = load_png_texture(ctx, meta.slug, meta.icon_png);
            apps.insert(
                id,
                AppRuntime {
                    meta,
                    installed,
                    release: None,
                    changelog: ChangelogState::Idle,
                    phase: AppPhase::Idle,
                    cancel: None,
                    running_count: 0,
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
            modal: None,
            install_dir_input,
            banner: None,
            initial_check_triggered: false,
            self_update: SelfUpdatePhase::Idle,
            self_cancel: None,
            self_restart_after: false,
            self_banner_dismissed: false,
            last_applied_theme: None,
        }
    }

    fn resolve_theme(&self, ctx: &egui::Context) -> ResolvedTheme {
        match self.state.settings.theme {
            ThemeMode::Obsidian => ResolvedTheme::Obsidian,
            ThemeMode::Blueprint => ResolvedTheme::Blueprint,
            ThemeMode::Paper => ResolvedTheme::Paper,
            ThemeMode::System => {
                if ctx.system_theme() == Some(egui::Theme::Light) {
                    ResolvedTheme::Paper
                } else {
                    ResolvedTheme::Obsidian
                }
            }
        }
    }

    fn persist(&mut self) {
        if let Err(e) = save_state(&self.state) {
            self.banner = Some(Banner {
                message: e,
                is_error: true,
            });
        }
    }

    fn rescan(&mut self) {
        for id in AppId::ALL {
            let meta = id.meta();
            let detected = detect_app(meta, &mut self.state);
            if let Some(app) = self.apps.get_mut(&id) {
                app.installed = detected;
            }
        }
        self.persist();
    }

    fn refresh_app_install_if_stale(&mut self, id: AppId) {
        if refresh_install_if_stale(&mut self.apps, &mut self.state, id) {
            self.persist();
        }
    }

    fn any_busy(&self) -> bool {
        self.apps.values().any(AppRuntime::is_busy)
            || matches!(
                self.self_update,
                SelfUpdatePhase::Checking | SelfUpdatePhase::Downloading { .. }
            )
    }

    fn apps_checking(&self) -> bool {
        self.apps
            .values()
            .any(|a| matches!(a.phase, AppPhase::Checking))
    }

    fn spawn_check_app(&mut self, ctx: &egui::Context, id: AppId) {
        let chimsim_variant = self.state.settings.chimsim_variant;
        let Some(entry) = self.apps.get_mut(&id) else {
            return;
        };
        if entry.is_busy() {
            return;
        }
        entry.phase = AppPhase::Checking;
        let prefer_appimage = entry
            .installed
            .as_ref()
            .is_some_and(|i| i.kind == InstallKind::AppImage);
        let meta = entry.meta;
        let tx = self.tx.clone();
        let ctx_bg = ctx.clone();

        std::thread::spawn(move || {
            let result = fetch_latest_release_with_variant(meta, prefer_appimage, chimsim_variant);
            let _ = tx.send(WorkerEvent::CheckFinished { id, result });
            ctx_bg.request_repaint();
        });
    }

    fn spawn_fetch_changelog(&mut self, ctx: &egui::Context, id: AppId, force: bool) {
        let Some(entry) = self.apps.get_mut(&id) else {
            return;
        };
        if matches!(entry.changelog, ChangelogState::Loading) {
            return;
        }
        if !force && matches!(entry.changelog, ChangelogState::Loaded(_)) {
            return;
        }
        entry.changelog = ChangelogState::Loading;
        let meta = entry.meta;
        let tx = self.tx.clone();
        let ctx_bg = ctx.clone();

        std::thread::spawn(move || {
            let result = fetch_changelog(meta);
            let _ = tx.send(WorkerEvent::ChangelogFinished { id, result });
            ctx_bg.request_repaint();
        });
    }

    fn open_details(&mut self, ctx: &egui::Context, id: AppId) {
        self.modal = Some(ActiveModal::Details(id));
        if self
            .apps
            .get(&id)
            .is_some_and(|e| matches!(e.changelog, ChangelogState::Idle | ChangelogState::Error(_)))
        {
            self.spawn_fetch_changelog(ctx, id, true);
        }
    }

    fn spawn_install_or_update(&mut self, ctx: &egui::Context, id: AppId) {
        let setup = {
            let Some(entry) = self.apps.get_mut(&id) else {
                return;
            };
            if entry.is_busy() {
                return;
            }
            let Some(release) = entry.release.clone() else {
                self.spawn_check_app(ctx, id);
                return;
            };
            let cancel = Arc::new(AtomicBool::new(false));
            entry.cancel = Some(Arc::clone(&cancel));
            entry.phase = AppPhase::Downloading {
                downloaded: 0,
                total: release.asset_size,
            };
            (
                entry.meta,
                release,
                entry.installed.clone(),
                self.state.settings.clone(),
                cancel,
            )
        };

        let (meta, release, existing, settings, cancel) = setup;
        let tx = self.tx.clone();
        let ctx_bg = ctx.clone();

        std::thread::spawn(move || {
            let mut last_emit = Instant::now() - PROGRESS_THROTTLE;
            let dl_res = download_and_verify(&release, &cancel, |downloaded, total| {
                let done = total > 0 && downloaded >= total;
                if !done && last_emit.elapsed() < PROGRESS_THROTTLE {
                    return;
                }
                last_emit = Instant::now();
                let ev = if done {
                    WorkerEvent::Installing { id }
                } else {
                    WorkerEvent::DownloadProgress {
                        id,
                        downloaded,
                        total,
                    }
                };
                let _ = tx.send(ev);
                ctx_bg.request_repaint();
            });

            let result = match dl_res {
                Ok(bytes) => {
                    let _ = tx.send(WorkerEvent::Installing { id });
                    ctx_bg.request_repaint();
                    install_release(meta, &release, &bytes, existing.as_ref(), &settings)
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(WorkerEvent::InstallFinished {
                id,
                release,
                result,
            });
            ctx_bg.request_repaint();
        });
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
        let ctx_bg = ctx.clone();

        std::thread::spawn(move || {
            let result = fetch_launcher_release(running_appimage);
            let _ = tx.send(WorkerEvent::SelfCheckFinished { result });
            ctx_bg.request_repaint();
        });
    }

    fn spawn_self_apply(
        &mut self,
        ctx: &egui::Context,
        release: ReleaseInfo,
        restart_after: bool,
    ) {
        if matches!(self.self_update, SelfUpdatePhase::Downloading { .. }) {
            if restart_after {
                self.self_restart_after = true;
            }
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
        let ctx_bg = ctx.clone();
        std::thread::spawn(move || {
            let mut last_emit = Instant::now() - PROGRESS_THROTTLE;
            let dl_res = download_and_verify(&release, &cancel, |downloaded, total| {
                let done = total > 0 && downloaded >= total;
                if !done && last_emit.elapsed() < PROGRESS_THROTTLE {
                    return;
                }
                last_emit = Instant::now();
                let _ = tx.send(WorkerEvent::SelfDownloadProgress { downloaded, total });
                ctx_bg.request_repaint();
            });
            let result = match dl_res {
                Ok(bytes) => apply_launcher_update(&release, &bytes),
                Err(e) => Err(e),
            };
            let _ = tx.send(WorkerEvent::SelfInstallFinished { release, result });
            ctx_bg.request_repaint();
        });
    }

    fn trigger_self_update_action(&mut self, ctx: &egui::Context, restart_after: bool) {
        match self.self_update.clone() {
            SelfUpdatePhase::Available(rel) => self.spawn_self_apply(ctx, rel, restart_after),
            SelfUpdatePhase::Downloading { .. } => {
                if restart_after {
                    self.self_restart_after = true;
                }
            }
            SelfUpdatePhase::Ready { target, .. } => {
                if let Err(e) = restart_self(&target) {
                    self.self_banner_dismissed = false;
                    self.self_update = SelfUpdatePhase::Error(e);
                }
            }
            _ => {}
        }
    }

    fn sync_all(&mut self, ctx: &egui::Context) {
        self.rescan();
        for id in AppId::ALL {
            self.spawn_check_app(ctx, id);
        }
        self.spawn_self_check(ctx);
    }

    fn update_all(&mut self, ctx: &egui::Context) {
        let targets: Vec<AppId> = AppId::ALL
            .into_iter()
            .filter(|id| self.apps.get(id).is_some_and(AppRuntime::has_update))
            .collect();
        for id in targets {
            self.spawn_install_or_update(ctx, id);
        }
    }

    fn launch_app_id(&mut self, ctx: &egui::Context, id: AppId) {
        // Re-detect before launching in case appimagelauncherd or the user renamed/moved the AppImage.
        self.refresh_app_install_if_stale(id);

        let Some((name, path)) = self.apps.get(&id).and_then(|e| {
            e.installed
                .as_ref()
                .map(|inst| (e.meta.full_name, inst.path.clone()))
        }) else {
            self.banner = Some(Banner {
                message: format!("{} is not installed", id.meta().full_name),
                is_error: true,
            });
            return;
        };

        if let Some(entry) = self.apps.get_mut(&id) {
            entry.running_count += 1;
        }
        let expected_banner = format!("Launched {}", name);
        let banner_for_exit = expected_banner.clone();
        let tx = self.tx.clone();
        let ctx_bg = ctx.clone();

        match launch_app_with_exit(&path, &[], move || {
            let _ = tx.send(WorkerEvent::AppExited {
                id,
                expected_banner: banner_for_exit,
            });
            ctx_bg.request_repaint();
        }) {
            Ok(()) => {
                if self.apps.get(&id).is_some_and(|a| a.running_count > 0) {
                    self.banner = Some(Banner {
                        message: expected_banner,
                        is_error: false,
                    });
                }
            }
            Err(e) => {
                finish_app_run(&mut self.apps, &mut self.banner, id, &expected_banner);
                self.banner = Some(Banner {
                    message: e,
                    is_error: true,
                });
            }
        }
    }

    fn uninstall_app_id(&mut self, id: AppId) {
        self.refresh_app_install_if_stale(id);
        let meta = id.meta();
        let existing = self.apps.get(&id).and_then(|a| a.installed.clone());
        let record = self.state.installed.get(meta.slug).cloned();
        match uninstall_app(meta, existing.as_ref(), record.as_ref()) {
            Ok(()) => {
                self.state.installed.remove(meta.slug);
                self.rescan();
                if let Some(entry) = self.apps.get_mut(&id) {
                    entry.phase = AppPhase::Idle;
                }
                self.banner = Some(Banner {
                    message: format!("Uninstalled {}", meta.full_name),
                    is_error: false,
                });
            }
            Err(e) => {
                self.banner = Some(Banner {
                    message: e,
                    is_error: true,
                });
            }
        }
    }

    fn set_chimsim_variant(&mut self, ctx: &egui::Context, variant: ChimSimVariant) {
        if self.state.settings.chimsim_variant == variant {
            return;
        }
        self.state.settings.chimsim_variant = variant;
        if let Some(entry) = self.apps.get_mut(&AppId::ChimSim) {
            if !entry.is_busy() {
                entry.release = None;
            }
        }
        self.persist();
        self.spawn_check_app(ctx, AppId::ChimSim);
    }

    fn handle_card_action(&mut self, ctx: &egui::Context, id: AppId, action: CardAction) {
        match action {
            CardAction::Launch => self.launch_app_id(ctx, id),
            CardAction::InstallOrUpdate => self.spawn_install_or_update(ctx, id),
            CardAction::Check => self.spawn_check_app(ctx, id),
            CardAction::Cancel => {
                if let Some(flag) = self.apps.get(&id).and_then(|a| a.cancel.as_ref()) {
                    flag.store(true, AtomicOrdering::Relaxed);
                }
            }
            CardAction::Uninstall => self.uninstall_app_id(id),
            CardAction::OpenDetails => self.open_details(ctx, id),
            CardAction::SetChimSimVariant(v) => self.set_chimsim_variant(ctx, v),
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        let mut settled = false;
        let mut refetch_changelog = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::CheckFinished { id, result } => {
                    if let Some(entry) = self.apps.get_mut(&id) {
                        match result {
                            Ok(rel) => {
                                let stale_changelog = matches!(
                                    &entry.changelog,
                                    ChangelogState::Loaded(entries)
                                        if !entries.iter().any(|e| e.tag_name == rel.tag_name)
                                );
                                if stale_changelog {
                                    entry.changelog = ChangelogState::Idle;
                                    if self.modal == Some(ActiveModal::Details(id)) {
                                        refetch_changelog.push(id);
                                    }
                                }
                                entry.release = Some(rel);
                                entry.phase = AppPhase::Idle;
                                self.state.last_check_epoch = Some(now_epoch_secs());
                                self.persist();
                            }
                            Err(e) => entry.phase = AppPhase::Error(e),
                        }
                    }
                    settled = true;
                }
                WorkerEvent::ChangelogFinished { id, result } => {
                    if let Some(entry) = self.apps.get_mut(&id) {
                        entry.changelog = match result {
                            Ok(entries) => ChangelogState::Loaded(entries),
                            Err(e) => ChangelogState::Error(e),
                        };
                    }
                    settled = true;
                }
                WorkerEvent::DownloadProgress {
                    id,
                    downloaded,
                    total,
                } => {
                    if let Some(entry) = self.apps.get_mut(&id) {
                        entry.phase = AppPhase::Downloading { downloaded, total };
                    }
                }
                WorkerEvent::Installing { id } => {
                    if let Some(entry) = self.apps.get_mut(&id) {
                        entry.phase = AppPhase::Installing;
                    }
                }
                WorkerEvent::InstallFinished {
                    id,
                    release,
                    result,
                } => {
                    let mut installed_info = None;
                    if let Some(entry) = self.apps.get_mut(&id) {
                        entry.cancel = None;
                        match result {
                            Ok(record) => {
                                entry.phase = AppPhase::Idle;
                                entry.release = Some(release);
                                installed_info = Some((entry.meta.full_name, record));
                            }
                            Err(e) => {
                                entry.phase = if e == "Download cancelled" {
                                    AppPhase::Idle
                                } else {
                                    AppPhase::Error(e)
                                };
                            }
                        }
                    }
                    if let Some((name, record)) = installed_info {
                        self.state.installed.insert(id.slug().to_string(), record);
                        self.rescan();
                        self.banner = Some(Banner {
                            message: format!("{} is ready", name),
                            is_error: false,
                        });
                    }
                    settled = true;
                }
                WorkerEvent::AppExited {
                    id,
                    expected_banner,
                } => {
                    finish_app_run(&mut self.apps, &mut self.banner, id, &expected_banner);
                    self.refresh_app_install_if_stale(id);
                }
                WorkerEvent::SelfCheckFinished { result } => {
                    let mut auto_apply = None;
                    match result {
                        Ok(rel) => {
                            if compare_versions(&rel.version, LAUNCHER_VERSION)
                                == Ordering::Greater
                            {
                                if self.state.settings.auto_update_launcher
                                    && self_update_writable()
                                {
                                    auto_apply = Some(rel);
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
                    }
                    if let Some(rel) = auto_apply {
                        self.spawn_self_apply(ctx, rel, false);
                    }
                    settled = true;
                }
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
                                if let Err(e) = restart_self(&target) {
                                    self.self_banner_dismissed = false;
                                    self.self_update = SelfUpdatePhase::Error(e);
                                }
                            } else {
                                self.self_banner_dismissed = false;
                                self.banner = Some(Banner {
                                    message: format!(
                                        "Launcher v{} staged; restart to apply",
                                        release.version
                                    ),
                                    is_error: false,
                                });
                                self.self_update = SelfUpdatePhase::Ready {
                                    version: release.version,
                                    target,
                                };
                            }
                        }
                        Err(e) => {
                            self.self_banner_dismissed = false;
                            self.self_update = if e == "Download cancelled" {
                                SelfUpdatePhase::Available(release)
                            } else {
                                SelfUpdatePhase::Error(e)
                            };
                        }
                    }
                    settled = true;
                }
            }
        }
        if settled && !self.any_busy() {
            trim_heap();
        }
        for id in refetch_changelog {
            self.spawn_fetch_changelog(ctx, id, true);
        }
    }

    fn visible_apps(&self) -> Vec<AppId> {
        let q = self.search.trim().to_ascii_lowercase();
        let mut ids: Vec<AppId> = AppId::ALL
            .into_iter()
            .filter(|id| {
                let Some(app) = self.apps.get(id) else {
                    return false;
                };
                match self.filter {
                    FilterTab::All => true,
                    FilterTab::Installed => app.installed.is_some(),
                    FilterTab::Updates => app.has_update(),
                    FilterTab::Available => app.installed.is_none(),
                }
            })
            .filter(|id| {
                if q.is_empty() {
                    return true;
                }
                let meta = id.meta();
                meta.full_name.to_ascii_lowercase().contains(&q)
                    || meta.slug.contains(&q)
                    || meta.discipline.to_ascii_lowercase().contains(&q)
                    || meta.tagline.to_ascii_lowercase().contains(&q)
                    || meta.subtitle.to_ascii_lowercase().contains(&q)
                    || meta.engine_label.to_ascii_lowercase().contains(&q)
            })
            .collect();

        match self.state.settings.sort {
            SortOrder::Suite => {}
            SortOrder::Name => {
                ids.sort_by(|a, b| a.meta().full_name.cmp(b.meta().full_name));
            }
            SortOrder::Status => {
                ids.sort_by_key(|id| {
                    self.apps
                        .get(id)
                        .map(|a| status_rank(a.status()))
                        .unwrap_or(9)
                });
            }
            SortOrder::ReleaseDate => {
                ids.sort_by(|a, b| {
                    let da = self
                        .apps
                        .get(a)
                        .and_then(|x| x.release.as_ref())
                        .map(|r| r.published_at.as_str())
                        .unwrap_or("");
                    let db = self
                        .apps
                        .get(b)
                        .and_then(|x| x.release.as_ref())
                        .map(|r| r.published_at.as_str())
                        .unwrap_or("");
                    db.cmp(da)
                });
            }
        }
        ids
    }

    fn render_top_bar(&mut self, ctx: &egui::Context, pal: &Palette) {
        let self_writable = self_update_writable();
        let btn_mode = sync_button_mode(
            &self.self_update,
            self_writable,
            self.self_restart_after,
            self.apps_checking(),
        );
        let spin_angle = if matches!(btn_mode, SyncButtonMode::Syncing | SyncButtonMode::Updating) {
            (ctx.input(|i| i.time) as f32 * 4.2) % TAU
        } else {
            0.0
        };

        egui::TopBottomPanel::top("header_bar")
            .exact_height(58.0)
            .frame(
                Frame::new()
                    .fill(pal.bg_bar)
                    .inner_margin(Margin::symmetric(22, 0)),
            )
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                ui.painter().line_segment(
                    [
                        Pos2::new(rect.min.x - 22.0, rect.max.y),
                        Pos2::new(rect.max.x + 22.0, rect.max.y),
                    ],
                    Stroke::new(1.0_f32, pal.border),
                );

                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;

                    // Orbital physics vector emblem + PolyChroms branding (clickable -> GitHub repo)
                    let brand_resp = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let (emblem_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                            paint_physics_emblem(
                                ui.painter(),
                                emblem_rect,
                                pal.primary,
                                pal.ok,
                            );

                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(
                                        RichText::new("POLY·PHYSIM")
                                            .font(font_semibold(15.0))
                                            .color(pal.text_primary),
                                    );
                                    accent_pill(ui, pal, "LAB HUB", pal.primary);
                                    Frame::new()
                                        .fill(pal.bg_inset)
                                        .stroke(Stroke::new(1.0_f32, pal.border_subtle))
                                        .corner_radius(CornerRadius::same(5))
                                        .inner_margin(Margin::symmetric(6, 1))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(format!("v{}", LAUNCHER_VERSION))
                                                    .font(font_mono(10.0))
                                                    .color(pal.text_muted),
                                            );
                                        });
                                });
                                ui.label(
                                    RichText::new("COMPUTATIONAL PHYSICS INSTRUMENT SUITE")
                                        .font(font_mono(9.5))
                                        .color(pal.text_muted),
                                );
                            });
                        })
                        .response
                        .interact(Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(format!("Open github.com/{}", LAUNCHER_GITHUB_REPO));

                    if brand_resp.clicked() {
                        open_url_or_folder(&format!("https://github.com/{}", LAUNCHER_GITHUB_REPO));
                    }

                    // Right-aligned controls
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;

                        let settings_open = matches!(self.modal, Some(ActiveModal::Settings));
                        let settings_resp = icon_label_button(
                            ui,
                            pal,
                            if settings_open {
                                BtnTone::Primary
                            } else {
                                BtnTone::Secondary
                            },
                            Some(VectorIcon::Settings),
                            "Settings",
                            32.0,
                            0.0,
                            false,
                        );
                        if settings_resp.clicked() {
                            if settings_open {
                                self.modal = None;
                            } else {
                                self.install_dir_input = self
                                    .state
                                    .settings
                                    .install_dir
                                    .to_string_lossy()
                                    .into_owned();
                                self.modal = Some(ActiveModal::Settings);
                            }
                        }

                        let (sync_label, sync_tone, sync_disabled, sync_tip) = match btn_mode {
                            SyncButtonMode::UpdateAndRestart => {
                                let tip = match &self.self_update {
                                    SelfUpdatePhase::Available(rel) => format!(
                                        "Update launcher v{} -> v{} and restart",
                                        LAUNCHER_VERSION, rel.version
                                    ),
                                    SelfUpdatePhase::Ready { version, .. } => {
                                        format!("Restart launcher to apply v{}", version)
                                    }
                                    _ => "Finish launcher update and restart".to_string(),
                                };
                                ("Update & Restart", BtnTone::Warn, false, tip)
                            }
                            SyncButtonMode::Updating => (
                                "Updating...",
                                BtnTone::Secondary,
                                true,
                                "Downloading and applying launcher update".to_string(),
                            ),
                            SyncButtonMode::Syncing => (
                                "Syncing...",
                                BtnTone::Accent(pal.busy),
                                true,
                                "Checking GitHub for latest builds".to_string(),
                            ),
                            SyncButtonMode::Sync => (
                                "Sync",
                                BtnTone::Accent(pal.primary),
                                false,
                                "Check GitHub for latest launcher and simulator releases"
                                    .to_string(),
                            ),
                        };

                        let sync_resp = icon_label_button(
                            ui,
                            pal,
                            sync_tone,
                            Some(VectorIcon::Sync),
                            sync_label,
                            32.0,
                            spin_angle,
                            sync_disabled,
                        )
                        .on_hover_text(sync_tip);
                        if sync_resp.clicked() {
                            match btn_mode {
                                SyncButtonMode::UpdateAndRestart => {
                                    self.trigger_self_update_action(ctx, true);
                                }
                                SyncButtonMode::Sync => self.sync_all(ctx),
                                _ => {}
                            }
                        }

                        let theme_resp = icon_label_button(
                            ui,
                            pal,
                            BtnTone::Accent(pal.primary),
                            Some(VectorIcon::Theme),
                            pal.theme.label(),
                            32.0,
                            0.0,
                            false,
                        )
                        .on_hover_text("Cycle theme: OBSIDIAN / BLUEPRINT / PAPER");
                        if theme_resp.clicked() {
                            self.state.settings.theme = pal.theme.next_mode();
                            self.persist();
                        }

                        let (sep_rect, _) =
                            ui.allocate_exact_size(Vec2::new(1.0, 20.0), Sense::hover());
                        ui.painter().line_segment(
                            [sep_rect.center_top(), sep_rect.center_bottom()],
                            Stroke::new(1.0_f32, pal.border),
                        );

                        if let Some(next_view) = view_switcher(ui, pal, self.state.settings.view) {
                            self.state.settings.view = next_view;
                            self.persist();
                        }
                    });
                });
            });
    }

    fn render_bottom_bar(&mut self, ctx: &egui::Context, pal: &Palette) {
        let installed_count = self.apps.values().filter(|a| a.installed.is_some()).count();
        let total_count = self.apps.len();
        let checking = self.apps_checking();
        let status_text = if checking {
            "TELEMETRY: SYNCING RELEASES...".to_string()
        } else if let Some(ts) = self.state.last_check_epoch {
            format!(
                "TELEMETRY: SYNCED {} · {}/{} LABS INSTALLED",
                format_relative_age(now_epoch_secs(), ts),
                installed_count,
                total_count
            )
        } else {
            format!(
                "TELEMETRY: LOCAL SCAN · {}/{} LABS INSTALLED",
                installed_count, total_count
            )
        };

        let host_text = format!(
            "HOST: {} {} · PREFIX: {}",
            std::env::consts::OS.to_ascii_uppercase(),
            std::env::consts::ARCH.to_ascii_uppercase(),
            shorten_home(&self.state.settings.install_dir)
        );

        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(32.0)
            .frame(
                Frame::new()
                    .fill(pal.bg_bar)
                    .inner_margin(Margin::symmetric(22, 0)),
            )
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                ui.painter().line_segment(
                    [
                        Pos2::new(rect.min.x - 22.0, rect.min.y),
                        Pos2::new(rect.max.x + 22.0, rect.min.y),
                    ],
                    Stroke::new(1.0_f32, pal.border),
                );

                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    let dot_color = if checking {
                        pal.busy
                    } else if self.banner.as_ref().is_some_and(|b| b.is_error) {
                        pal.err
                    } else {
                        pal.ok
                    };
                    ui.painter()
                        .circle_filled(dot_rect.center(), 3.2, dot_color);

                    ui.label(
                        RichText::new(status_text)
                            .font(font_mono(10.0))
                            .color(pal.text_muted),
                    );

                    if let Some(banner) = self.banner.clone() {
                        ui.label(
                            RichText::new("·")
                                .font(font_mono(10.0))
                                .color(pal.text_muted),
                        );
                        let color = if banner.is_error { pal.err } else { pal.ok };
                        ui.label(
                            RichText::new(&banner.message)
                                .font(font_mono(10.5))
                                .color(color),
                        );
                        if icon_only_button(
                            ui,
                            pal,
                            BtnTone::Ghost,
                            VectorIcon::Close,
                            18.0,
                            9.0,
                        )
                        .on_hover_text("Dismiss notification")
                        .clicked()
                        {
                            self.banner = None;
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(host_text)
                                .font(font_mono(10.0))
                                .color(pal.text_muted),
                        );
                    });
                });
            });
    }

    fn render_self_update_banner(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, pal: &Palette) {
        if self.self_banner_dismissed {
            return;
        }
        let phase = self.self_update.clone();
        if matches!(
            phase,
            SelfUpdatePhase::Idle | SelfUpdatePhase::Checking | SelfUpdatePhase::UpToDate(_)
        ) {
            return;
        }

        let stripe = match &phase {
            SelfUpdatePhase::Available(_) | SelfUpdatePhase::Downloading { .. } => pal.primary,
            SelfUpdatePhase::Ready { .. } => pal.ok,
            SelfUpdatePhase::Error(_) => pal.err,
            _ => pal.border,
        };
        let fill = pal.blend(
            pal.bg_surface,
            stripe,
            if pal.theme.is_dark() { 0.11 } else { 0.08 },
        );

        let frame_resp = Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, pal.blend(pal.border, stripe, 0.55)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin {
                left: 14,
                right: 12,
                top: 10,
                bottom: 10,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    match &phase {
                        SelfUpdatePhase::Available(rel) => {
                            ui.label(
                                RichText::new(format!(
                                    "Launcher update available: v{} -> v{}",
                                    LAUNCHER_VERSION, rel.version
                                ))
                                .font(font_medium(12.5))
                                .color(pal.text_primary),
                            );
                            ui.label(
                                RichText::new(format!("({})", format_bytes(rel.asset_size)))
                                    .font(font_mono(11.5))
                                    .color(pal.text_muted),
                            );
                        }
                        SelfUpdatePhase::Downloading {
                            release,
                            downloaded,
                            total,
                        } => {
                            let pct = if *total > 0 {
                                ((*downloaded as f32 / *total as f32) * 100.0).min(100.0) as u32
                            } else {
                                0
                            };
                            let detail = if *total > 0 {
                                format!(
                                    "{} / {} ({}%)",
                                    format_bytes(*downloaded),
                                    format_bytes(*total),
                                    pct
                                )
                            } else {
                                format!("{}...", format_bytes(*downloaded))
                            };
                            ui.label(
                                RichText::new(format!("Downloading launcher v{}", release.version))
                                    .font(font_medium(12.5))
                                    .color(pal.text_primary),
                            );
                            ui.label(
                                RichText::new(detail)
                                    .font(font_mono(11.5))
                                    .color(pal.text_secondary),
                            );
                            let frac = (*total > 0)
                                .then(|| (*downloaded as f32 / *total as f32).clamp(0.0, 1.0));
                            paint_progress_bar(ui, pal, 140.0, 6.0, frac, pal.primary);
                        }
                        SelfUpdatePhase::Ready { version, .. } => {
                            ui.label(
                                RichText::new(format!(
                                    "Launcher v{} downloaded and verified. Restart to apply.",
                                    version
                                ))
                                .font(font_medium(12.5))
                                .color(pal.ok),
                            );
                        }
                        SelfUpdatePhase::Error(msg) => {
                            ui.label(
                                RichText::new(format!("Launcher update failed: {}", msg))
                                    .font(font_medium(12.5))
                                    .color(pal.err),
                            );
                        }
                        _ => {}
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if icon_only_button(ui, pal, BtnTone::Ghost, VectorIcon::Close, 26.0, 11.0)
                            .on_hover_text("Dismiss")
                            .clicked()
                        {
                            self.self_banner_dismissed = true;
                        }
                        match &phase {
                            SelfUpdatePhase::Available(rel) => {
                                if self_update_writable() {
                                    if icon_label_button(
                                        ui,
                                        pal,
                                        BtnTone::Primary,
                                        None,
                                        "Update & Restart",
                                        28.0,
                                        0.0,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        self.trigger_self_update_action(ctx, true);
                                    }
                                } else if icon_label_button(
                                    ui,
                                    pal,
                                    BtnTone::Secondary,
                                    Some(VectorIcon::External),
                                    "Open Release",
                                    28.0,
                                    0.0,
                                    false,
                                )
                                .clicked()
                                {
                                    if let Ok(url) = validate_https_url(&rel.html_url) {
                                        open_url_or_folder(&url);
                                    }
                                }
                            }
                            SelfUpdatePhase::Downloading { .. } => {
                                if icon_label_button(
                                    ui,
                                    pal,
                                    BtnTone::Secondary,
                                    None,
                                    "Cancel",
                                    28.0,
                                    0.0,
                                    false,
                                )
                                .clicked()
                                {
                                    if let Some(flag) = &self.self_cancel {
                                        flag.store(true, AtomicOrdering::Relaxed);
                                    }
                                }
                            }
                            SelfUpdatePhase::Ready { .. } => {
                                if icon_label_button(
                                    ui,
                                    pal,
                                    BtnTone::Primary,
                                    None,
                                    "Restart Now",
                                    28.0,
                                    0.0,
                                    false,
                                )
                                .clicked()
                                {
                                    self.trigger_self_update_action(ctx, true);
                                }
                            }
                            SelfUpdatePhase::Error(_) => {
                                if icon_label_button(
                                    ui,
                                    pal,
                                    BtnTone::Secondary,
                                    None,
                                    "Retry",
                                    28.0,
                                    0.0,
                                    false,
                                )
                                .clicked()
                                {
                                    self.spawn_self_check(ctx);
                                }
                            }
                            _ => {}
                        }
                    });
                });
            })
            .response;

        let strip_rect = Rect::from_min_max(
            Pos2::new(frame_resp.rect.min.x + 1.0, frame_resp.rect.min.y + 4.0),
            Pos2::new(frame_resp.rect.min.x + 4.0, frame_resp.rect.max.y - 4.0),
        );
        ui.painter()
            .rect_filled(strip_rect, CornerRadius::same(2), stripe);

        ui.add_space(12.0);
    }

    fn render_toolbar(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        pal: &Palette,
        shown_count: usize,
    ) {
        let total = self.apps.len();
        let installed = self.apps.values().filter(|a| a.installed.is_some()).count();
        let updates = self.apps.values().filter(|a| a.has_update()).count();
        let available = total.saturating_sub(installed);

        Frame::new()
            .fill(pal.bg_bar)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width() - 24.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    let tabs = [
                        (FilterTab::All, "All", total, pal.primary),
                        (FilterTab::Installed, "Online", installed, pal.ok),
                        (FilterTab::Updates, "Updates", updates, pal.warn),
                        (FilterTab::Available, "Available", available, pal.info),
                    ];
                    for (tab, label, count, color) in tabs {
                        let active = self.filter == tab;
                        if filter_tab_button(
                            ui,
                            pal,
                            label,
                            count,
                            active,
                            color,
                            tab == FilterTab::Updates && updates > 0,
                        )
                        .clicked()
                        {
                            self.filter = tab;
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;

                        let search_w = if ui.available_width() > 380.0 {
                            214.0
                        } else {
                            160.0
                        };
                        Frame::new()
                            .fill(pal.bg_inset)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 0))
                            .show(ui, |ui| {
                                ui.set_height(30.0);
                                ui.set_width(search_w);
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (icon_rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    paint_vector_icon(
                                        ui.painter(),
                                        icon_rect,
                                        VectorIcon::Search,
                                        pal.primary,
                                        0.0,
                                    );

                                    let clear_reserve =
                                        if self.search.is_empty() { 0.0 } else { 22.0 };
                                    let edit_w = (ui.available_width() - clear_reserve).max(60.0);
                                    ui.add_sized(
                                        Vec2::new(edit_w, 20.0),
                                        TextEdit::singleline(&mut self.search)
                                            .frame(false)
                                            .vertical_align(Align::Center)
                                            .font(font_regular(12.5))
                                            .hint_text(
                                                RichText::new("Filter instruments...")
                                                    .font(font_regular(12.5))
                                                    .color(pal.text_muted),
                                            ),
                                    );

                                    if !self.search.is_empty()
                                        && icon_only_button(
                                            ui,
                                            pal,
                                            BtnTone::Ghost,
                                            VectorIcon::Close,
                                            18.0,
                                            9.0,
                                        )
                                        .on_hover_text("Clear search")
                                        .clicked()
                                    {
                                        self.search.clear();
                                    }
                                });
                            });

                        if self.state.settings.view == ViewMode::Grid {
                            let sort_id = Id::new("sort_order_popup");
                            let sort_label =
                                format!("Order: {}", sort_order_label(self.state.settings.sort));
                            let sort_resp = dropdown_button(ui, pal, &sort_label, 30.0);
                            if sort_resp.clicked() {
                                ui.memory_mut(|m| m.toggle_popup(sort_id));
                            }
                            egui::popup_below_widget(
                                ui,
                                sort_id,
                                &sort_resp,
                                PopupCloseBehavior::CloseOnClickOutside,
                                |ui| {
                                    ui.set_min_width(156.0);
                                    for order in [
                                        SortOrder::Suite,
                                        SortOrder::Name,
                                        SortOrder::Status,
                                        SortOrder::ReleaseDate,
                                    ] {
                                        let selected = self.state.settings.sort == order;
                                        if menu_row(
                                            ui,
                                            pal,
                                            sort_order_label(order),
                                            selected,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            if !selected {
                                                self.state.settings.sort = order;
                                                self.persist();
                                            }
                                            ui.memory_mut(|m| m.close_popup());
                                        }
                                    }
                                },
                            );
                        }

                        if updates > 0 {
                            let label = format!("Update All ({})", updates);
                            if icon_label_button(
                                ui,
                                pal,
                                BtnTone::Warn,
                                Some(VectorIcon::Download),
                                &label,
                                30.0,
                                0.0,
                                false,
                            )
                            .clicked()
                            {
                                self.update_all(ctx);
                            }
                        }
                    });
                });
            });

        ui.add_space(12.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                RichText::new("SIMULATION WORKBENCH  //  ACTIVE INSTRUMENTS")
                    .font(font_mono(10.5))
                    .color(pal.text_muted),
            );
            if self.filter != FilterTab::All || !self.search.trim().is_empty() {
                let clear = ui
                    .add(
                        egui::Label::new(
                            RichText::new("Clear filters")
                                .font(font_medium(11.5))
                                .color(pal.primary),
                        )
                        .sense(Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                if clear.clicked() {
                    self.filter = FilterTab::All;
                    self.search.clear();
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let count_label = if shown_count == total {
                    format!("{} INSTRUMENTS", total)
                } else {
                    format!("{} / {} INSTRUMENTS", shown_count, total)
                };
                ui.label(
                    RichText::new(count_label)
                        .font(font_mono(10.5))
                        .color(pal.text_muted),
                );
            });
        });

        ui.add_space(10.0);
    }

    fn render_grid(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, pal: &Palette, ids: &[AppId]) {
        if ids.is_empty() {
            render_empty_state(ui, pal);
            return;
        }

        let avail_w = ui.available_width();
        let cols = grid_column_count(avail_w, CARD_GAP);
        let card_w =
            ((avail_w - CARD_GAP * (cols.saturating_sub(1) as f32)) / cols as f32).max(260.0);
        let chimsim_variant = self.state.settings.chimsim_variant;

        let mut pending: Option<(AppId, CardAction)> = None;

        for row in ids.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = CARD_GAP;
                for &id in row {
                    if let Some(app) = self.apps.get(&id) {
                        if let Some(act) =
                            render_app_card(ui, pal, app, chimsim_variant, card_w, CARD_HEIGHT)
                        {
                            pending = Some((id, act));
                        }
                    }
                }
            });
            ui.add_space(CARD_GAP);
        }

        if let Some((id, act)) = pending {
            self.handle_card_action(ctx, id, act);
        }
    }

    fn render_table(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        pal: &Palette,
        ids: &[AppId],
    ) {
        if ids.is_empty() {
            render_empty_state(ui, pal);
            return;
        }

        let chimsim_variant = self.state.settings.chimsim_variant;
        let mut pending: Option<(AppId, CardAction)> = None;

        Frame::new()
            .fill(pal.bg_surface)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .corner_radius(CornerRadius::same(10))
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                let show_engine = avail_w >= 960.0;
                let show_released = avail_w >= 820.0;

                let col_gap = 12.0_f32;
                let col_count = 5 + usize::from(show_engine) + usize::from(show_released);
                let total_gap = col_gap * (col_count.saturating_sub(1) as f32);
                let w_actions = 184.0_f32;
                let w_released = if show_released { 96.0 } else { 0.0 };
                let w_latest = 74.0_f32;
                let w_local = 74.0_f32;
                let w_status = 122.0_f32;
                let fixed = w_actions + w_released + w_latest + w_local + w_status + total_gap + 28.0;
                let rem = (avail_w - fixed).max(210.0);
                let (w_app, w_engine) = if show_engine {
                    ((rem * 0.56).max(210.0), (rem * 0.44).max(150.0))
                } else {
                    (rem, 0.0)
                };

                Frame::new()
                    .fill(pal.bg_bar)
                    .corner_radius(CornerRadius {
                        nw: 9,
                        ne: 9,
                        sw: 0,
                        se: 0,
                    })
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(avail_w - 28.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = col_gap;
                            table_header_cell(ui, pal, "INSTRUMENT", w_app);
                            if show_engine {
                                table_header_cell(ui, pal, "SOLVER / ENGINE", w_engine);
                            }
                            table_header_cell(ui, pal, "STATUS", w_status);
                            table_header_cell(ui, pal, "LOCAL", w_local);
                            table_header_cell(ui, pal, "LATEST", w_latest);
                            if show_released {
                                table_header_cell(ui, pal, "RELEASED", w_released);
                            }
                            table_header_cell(ui, pal, "", w_actions);
                        });
                    });

                ui.spacing_mut().item_spacing.y = 0.0;
                for (idx, &id) in ids.iter().enumerate() {
                    let Some(app) = self.apps.get(&id) else {
                        continue;
                    };
                    let accent = pal.app_accent(app.meta.accent_rgb);
                    let (row_rect, row_resp) =
                        ui.allocate_exact_size(Vec2::new(avail_w, 56.0), Sense::click());
                    let row_resp = row_resp.on_hover_cursor(CursorIcon::PointingHand);
                    let row_hovered = ui.rect_contains_pointer(row_rect);
                    if row_hovered {
                        let cr = if idx + 1 == ids.len() {
                            CornerRadius {
                                nw: 0,
                                ne: 0,
                                sw: 9,
                                se: 9,
                            }
                        } else {
                            CornerRadius::ZERO
                        };
                        ui.painter()
                            .rect_filled(row_rect, cr, pal.bg_surface_hover);
                    }
                    ui.painter().line_segment(
                        [
                            Pos2::new(row_rect.min.x, row_rect.min.y),
                            Pos2::new(row_rect.max.x, row_rect.min.y),
                        ],
                        Stroke::new(1.0_f32, pal.border_subtle),
                    );

                    let mut row_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(row_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 0))
                        .show(&mut row_ui, |ui| {
                            ui.set_height(56.0);
                            ui.horizontal_centered(|ui| {
                                ui.spacing_mut().item_spacing.x = col_gap;

                                // Col 1: App icon + Two-tone title + LAB index/discipline
                                table_cell(
                                    ui,
                                    w_app,
                                    44.0,
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 10.0;
                                        if paint_app_icon_tile(ui, pal, app, 34.0, 8).clicked() {
                                            pending = Some((id, CardAction::OpenDetails));
                                        }
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            if render_two_tone_title(ui, pal, app.meta, accent, 13.5)
                                                .clicked()
                                            {
                                                pending = Some((id, CardAction::OpenDetails));
                                            }
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                ui.label(
                                                    RichText::new(format!(
                                                        "LAB {}",
                                                        app.meta.index_label
                                                    ))
                                                    .font(font_mono(9.5))
                                                    .color(accent),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(app.meta.discipline)
                                                            .font(font_mono(9.5))
                                                            .color(pal.text_muted),
                                                    )
                                                    .truncate(),
                                                );
                                            });
                                        });
                                    },
                                );

                                // Col 2: Engine
                                if show_engine {
                                    table_cell(
                                        ui,
                                        w_engine,
                                        32.0,
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(app.meta.engine_label)
                                                        .font(font_mono(11.0))
                                                        .color(pal.text_secondary),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(app.meta.engine_label);
                                        },
                                    );
                                }

                                // Col 3: Status
                                table_cell(
                                    ui,
                                    w_status,
                                    32.0,
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        if app.is_running() {
                                            status_pill(ui, pal, "RUNNING", pal.ok);
                                        } else {
                                            render_status_pill(ui, pal, app.status());
                                        }
                                    },
                                );

                                // Col 4: Installed
                                table_cell(
                                    ui,
                                    w_local,
                                    32.0,
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let txt = app
                                            .installed
                                            .as_ref()
                                            .map(|i| format!("v{}", i.version))
                                            .unwrap_or_else(|| "—".to_string());
                                        ui.label(
                                            RichText::new(txt)
                                                .font(font_mono(11.5))
                                                .color(if app.installed.is_some() {
                                                    pal.text_primary
                                                } else {
                                                    pal.text_muted
                                                }),
                                        );
                                    },
                                );

                                // Col 5: Latest
                                table_cell(
                                    ui,
                                    w_latest,
                                    32.0,
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let txt = app
                                            .release
                                            .as_ref()
                                            .map(|r| format!("v{}", r.version))
                                            .unwrap_or_else(|| "—".to_string());
                                        ui.label(
                                            RichText::new(txt)
                                                .font(font_mono(11.5))
                                                .color(if app.has_update() {
                                                    pal.warn
                                                } else if app.release.is_some() {
                                                    pal.text_secondary
                                                } else {
                                                    pal.text_muted
                                                }),
                                        );
                                    },
                                );

                                // Col 6: Released
                                if show_released {
                                    table_cell(
                                        ui,
                                        w_released,
                                        32.0,
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            let date = app
                                                .release
                                                .as_ref()
                                                .map(|r| format_release_date(&r.published_at))
                                                .filter(|s| !s.is_empty())
                                                .unwrap_or_else(|| "—".to_string());
                                            ui.label(
                                                RichText::new(date)
                                                    .font(font_regular(11.5))
                                                    .color(pal.text_muted),
                                            );
                                        },
                                    );
                                }

                                // Col 7: Actions
                                table_cell(
                                    ui,
                                    w_actions,
                                    32.0,
                                    Layout::right_to_left(Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        match &app.phase {
                                            AppPhase::Downloading { downloaded, total } => {
                                                if icon_label_button(
                                                    ui,
                                                    pal,
                                                    BtnTone::Secondary,
                                                    None,
                                                    "Cancel",
                                                    28.0,
                                                    0.0,
                                                    false,
                                                )
                                                .clicked()
                                                {
                                                    pending = Some((id, CardAction::Cancel));
                                                }
                                                let pct = if *total > 0 {
                                                    format!(
                                                        "{}%",
                                                        ((*downloaded as f32 / *total as f32)
                                                            * 100.0)
                                                            .min(100.0)
                                                            as u32
                                                    )
                                                } else {
                                                    "...".to_string()
                                                };
                                                ui.label(
                                                    RichText::new(pct)
                                                        .font(font_mono(11.5))
                                                        .color(accent),
                                                );
                                            }
                                            AppPhase::Installing => {
                                                ui.label(
                                                    RichText::new("Deploying...")
                                                        .font(font_mono(11.5))
                                                        .color(pal.busy),
                                                );
                                            }
                                            _ => {
                                                if let Some(act) = render_overflow_menu_btn(
                                                    ui,
                                                    pal,
                                                    app,
                                                    chimsim_variant,
                                                    "tbl",
                                                    28.0,
                                                ) {
                                                    pending = Some((id, act));
                                                }

                                                let (label, tone, act, disabled) =
                                                    primary_action_spec(
                                                        pal,
                                                        app,
                                                        chimsim_variant,
                                                        true,
                                                    );
                                                if icon_label_button(
                                                    ui, pal, tone, None, &label, 28.0, 0.0,
                                                    disabled,
                                                )
                                                .clicked()
                                                {
                                                    pending = Some((id, act));
                                                }

                                                if id == AppId::ChimSim {
                                                    if let Some(v) = render_variant_menu_btn(
                                                        ui,
                                                        pal,
                                                        chimsim_variant,
                                                        "tbl_var",
                                                        28.0,
                                                    ) {
                                                        pending = Some((
                                                            id,
                                                            CardAction::SetChimSimVariant(v),
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    },
                                );
                            });
                        });
                    if pending.is_none() && row_resp.clicked() {
                        pending = Some((id, CardAction::OpenDetails));
                    }
                }
            });

        if let Some((id, act)) = pending {
            self.handle_card_action(ctx, id, act);
        }
    }

    fn render_modal(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(active) = self.modal else {
            return;
        };
        match active {
            ActiveModal::Details(id) => self.render_details_modal(ctx, pal, id),
            ActiveModal::Settings => self.render_settings_modal(ctx, pal),
        }
    }

    fn render_details_modal(&mut self, ctx: &egui::Context, pal: &Palette, id: AppId) {
        let Some(app) = self.apps.get(&id) else {
            self.modal = None;
            return;
        };
        let meta = app.meta;
        let accent = pal.app_accent(meta.accent_rgb);
        let status = app.status();
        let running = app.is_running();
        let has_update = app.has_update();
        let installed = app.installed.clone();
        let release = app.release.clone();
        let phase = app.phase.clone();
        let icon = app.icon.clone();
        let changelog_loading = matches!(app.changelog, ChangelogState::Loading);
        let changelog_loaded = match &app.changelog {
            ChangelogState::Loaded(entries) => Some(entries.clone()),
            _ => None,
        };
        let changelog_error = match &app.changelog {
            ChangelogState::Error(e) => Some(e.clone()),
            _ => None,
        };
        let chimsim_variant = self.state.settings.chimsim_variant;
        let variant_mismatch = app.has_variant_mismatch(chimsim_variant);

        let modal_w = (ctx.screen_rect().width() - 48.0).clamp(400.0, 720.0);
        let body_max_h = (ctx.screen_rect().height() - 260.0).max(140.0);
        let mut close_requested = false;
        let mut refresh_changelog = false;
        let mut action: Option<CardAction> = None;

        let modal_resp = Modal::new(Id::new("details_modal"))
            .backdrop_color(pal.scrim)
            .frame(modal_frame(pal, accent))
            .show(ctx, |ui| {
                ui.set_width(modal_w);

                // Header
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    paint_icon_box(ui, pal, icon.as_ref(), meta.accent_rgb, 48.0, 10);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            accent_pill(ui, pal, &format!("LAB {}", meta.index_label), accent);
                            ui.label(
                                RichText::new(meta.discipline)
                                    .font(font_mono(10.0))
                                    .color(pal.text_muted),
                            );
                        });
                        render_two_tone_title(ui, pal, meta, accent, 18.0);
                        ui.label(
                            RichText::new(meta.subtitle)
                                .font(font_regular(12.5))
                                .color(pal.text_secondary),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if icon_only_button(ui, pal, BtnTone::Ghost, VectorIcon::Close, 28.0, 12.0)
                            .on_hover_text("Close (Esc)")
                            .clicked()
                        {
                            close_requested = true;
                        }
                    });
                });

                ui.add_space(12.0);
                egui::ScrollArea::vertical()
                    .id_salt(("details_body", meta.slug))
                    .max_height(body_max_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin {
                                left: 0,
                                right: 10,
                                top: 0,
                                bottom: 0,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(meta.description)
                                        .font(font_regular(13.0))
                                        .color(pal.text_secondary),
                                );

                if let AppPhase::Error(err_msg) = &phase {
                    ui.add_space(10.0);
                    alert_box(ui, pal, pal.err, err_msg);
                }

                if let Some(inst) = &installed {
                    if !inst.shadowed_paths.is_empty() {
                        ui.add_space(10.0);
                        let joined = inst
                            .shadowed_paths
                            .iter()
                            .map(|p| shorten_home(p))
                            .collect::<Vec<_>>()
                            .join(", ");
                        alert_box(
                            ui,
                            pal,
                            pal.warn,
                            &format!("Shadowed executable(s) also found on PATH: {}", joined),
                        );
                    }
                }

                ui.add_space(14.0);

                Frame::new()
                    .fill(pal.bg_inset)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let mut first = true;

                        spec_row_custom(ui, pal, "Status", &mut first, |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if running {
                                status_pill(ui, pal, "RUNNING", pal.ok);
                            }
                            render_status_pill(ui, pal, status);
                        });

                        if id == AppId::ChimSim {
                            spec_row_custom(ui, pal, "Build Image", &mut first, |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if let Some(v) = installed.as_ref().and_then(|i| i.variant) {
                                    ui.label(
                                        RichText::new(format!(
                                            "Installed: {}",
                                            variant_short_label(v)
                                        ))
                                        .font(font_mono(11.0))
                                        .color(pal.text_muted),
                                    );
                                }
                                Frame::new()
                                    .fill(pal.bg_surface)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::same(2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            for (v, lbl) in [
                                                (ChimSimVariant::Ai, "AI (Qwen2.5)"),
                                                (ChimSimVariant::NoAi, "No AI (Pure Rust)"),
                                            ] {
                                                let active = chimsim_variant == v;
                                                if segmented_btn(ui, pal, None, lbl, active)
                                                    .clicked()
                                                    && !active
                                                {
                                                    action = Some(CardAction::SetChimSimVariant(v));
                                                }
                                            }
                                        });
                                    });
                            });
                        }

                        let inst_val = match &installed {
                            Some(i) => format!(
                                "v{} ({})",
                                i.version,
                                match i.kind {
                                    InstallKind::Binary => "Binary",
                                    InstallKind::AppImage => "AppImage",
                                }
                            ),
                            None => "Not installed".to_string(),
                        };
                        spec_row_text(ui, pal, "Installed", &inst_val, true, &mut first);

                        if let Some(i) = &installed {
                            spec_row_text(
                                ui,
                                pal,
                                "Location",
                                &shorten_home(&i.path),
                                true,
                                &mut first,
                            );
                            spec_row_text(
                                ui,
                                pal,
                                "Integrity",
                                if i.sha256_verified {
                                    "SHA-256 verified"
                                } else {
                                    "Detected locally"
                                },
                                false,
                                &mut first,
                            );
                        }

                        let latest_val = match &release {
                            Some(r) => format!("{} ({})", r.tag_name, format_bytes(r.asset_size)),
                            None => "Not checked yet".to_string(),
                        };
                        spec_row_text(ui, pal, "Latest", &latest_val, true, &mut first);

                        if let Some(r) = &release {
                            let date = format_release_date(&r.published_at);
                            if !date.is_empty() {
                                spec_row_text(ui, pal, "Released", &date, false, &mut first);
                            }
                        }

                        spec_row_text(ui, pal, "Engine", meta.engine_label, true, &mut first);
                    });

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(
                        RichText::new("Changelog")
                            .font(font_semibold(12.5))
                            .color(pal.text_primary),
                    );
                    if changelog_loading {
                        ui.label(
                            RichText::new("Loading releases...")
                                .font(font_mono(10.5))
                                .color(pal.busy),
                        );
                    } else if let Some(entries) = &changelog_loaded {
                        ui.label(
                            RichText::new(format!(
                                "{} {}",
                                entries.len(),
                                if entries.len() == 1 {
                                    "release"
                                } else {
                                    "releases"
                                }
                            ))
                            .font(font_mono(10.5))
                            .color(pal.text_muted),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let resp = icon_only_button(
                            ui,
                            pal,
                            BtnTone::Ghost,
                            VectorIcon::Sync,
                            24.0,
                            12.0,
                        )
                        .on_hover_text("Refresh changelog from GitHub");
                        if resp.clicked() && !changelog_loading {
                            refresh_changelog = true;
                        }
                    });
                });
                ui.add_space(6.0);
                Frame::new()
                    .fill(pal.bg_inset)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                                if let Some(entries) =
                                    changelog_loaded.as_ref().filter(|e| !e.is_empty())
                                {
                                    let latest_tag = release
                                        .as_ref()
                                        .map(|r| r.tag_name.as_str())
                                        .or_else(|| {
                                            entries
                                                .iter()
                                                .find(|e| !e.prerelease)
                                                .map(|e| e.tag_name.as_str())
                                        });
                                    for (idx, entry) in entries.iter().enumerate() {
                                        if idx > 0 {
                                            ui.add_space(10.0);
                                            draw_divider(ui, pal);
                                            ui.add_space(10.0);
                                        }
                                        let is_latest = latest_tag == Some(entry.tag_name.as_str());
                                        let is_installed = installed
                                            .as_ref()
                                            .is_some_and(|i| i.version == entry.version);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            ui.label(
                                                RichText::new(&entry.tag_name)
                                                    .font(font_semibold(12.5))
                                                    .color(if is_latest {
                                                        accent
                                                    } else {
                                                        pal.text_primary
                                                    }),
                                            );
                                            if is_latest {
                                                accent_pill(ui, pal, "LATEST", accent);
                                            }
                                            if is_installed {
                                                status_pill(ui, pal, "INSTALLED", pal.ok);
                                            }
                                            if entry.prerelease {
                                                accent_pill(ui, pal, "PRE-RELEASE", pal.warn);
                                            }
                                            let show_title = entry.title != entry.tag_name
                                                && entry.title
                                                    != format!(
                                                        "{} {}",
                                                        meta.full_name, entry.tag_name
                                                    );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    if validate_https_url(&entry.html_url).is_ok()
                                                        && icon_only_button(
                                                            ui,
                                                            pal,
                                                            BtnTone::Ghost,
                                                            VectorIcon::External,
                                                            20.0,
                                                            11.0,
                                                        )
                                                        .on_hover_text("Open release on GitHub")
                                                        .clicked()
                                                    {
                                                        open_url_or_folder(&entry.html_url);
                                                    }
                                                    let date =
                                                        format_release_date(&entry.published_at);
                                                    if !date.is_empty() {
                                                        ui.label(
                                                            RichText::new(date)
                                                                .font(font_mono(10.5))
                                                                .color(pal.text_muted),
                                                        );
                                                    }
                                                    if show_title {
                                                        ui.with_layout(
                                                            Layout::left_to_right(Align::Center),
                                                            |ui| {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(&entry.title)
                                                                            .font(font_medium(11.5))
                                                                            .color(pal.text_secondary),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            },
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(4.0);
                                        if entry.body.trim().is_empty() {
                                            ui.label(
                                                RichText::new("No release notes provided.")
                                                    .font(font_regular(11.5))
                                                    .color(pal.text_muted),
                                            );
                                        } else {
                                            render_markdown_notes(ui, pal, accent, &entry.body);
                                        }
                                    }
                                } else {
                                    if let Some(err) = &changelog_error {
                                        alert_box(
                                            ui,
                                            pal,
                                            pal.warn,
                                            &format!("Full changelog unavailable: {}", err),
                                        );
                                        if release
                                            .as_ref()
                                            .is_some_and(|r| !r.notes.trim().is_empty())
                                        {
                                            ui.add_space(8.0);
                                        }
                                    }
                                    if let Some(rel) =
                                        release.as_ref().filter(|r| !r.notes.trim().is_empty())
                                    {
                                        ui.label(
                                            RichText::new(if rel.title.trim().is_empty() {
                                                rel.tag_name.as_str()
                                            } else {
                                                rel.title.trim()
                                            })
                                            .font(font_semibold(12.5))
                                            .color(accent),
                                        );
                                        ui.add_space(4.0);
                                        render_markdown_notes(ui, pal, accent, rel.notes.trim());
                                    } else if changelog_loading {
                                        ui.label(
                                            RichText::new("Fetching release history from GitHub...")
                                                .font(font_regular(12.0))
                                                .color(pal.text_muted),
                                        );
                                    } else if changelog_error.is_none() {
                                        ui.label(
                                            RichText::new("No changelog entries published yet.")
                                                .font(font_regular(12.0))
                                                .color(pal.text_muted),
                                        );
                                    }
                                }
                    });
                            });
                    });

                ui.add_space(12.0);
                draw_divider(ui, pal);
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    if installed.is_some() {
                        if icon_label_button(
                            ui,
                            pal,
                            BtnTone::Accent(accent),
                            Some(VectorIcon::Play),
                            "Launch Lab",
                            32.0,
                            0.0,
                            false,
                        )
                        .clicked()
                        {
                            action = Some(CardAction::Launch);
                        }
                        if has_update {
                            if icon_label_button(
                                ui,
                                pal,
                                BtnTone::Warn,
                                Some(VectorIcon::Download),
                                "Update Now",
                                32.0,
                                0.0,
                                false,
                            )
                            .clicked()
                            {
                                action = Some(CardAction::InstallOrUpdate);
                            }
                        } else if variant_mismatch {
                            let lbl = format!("Install {}", variant_short_label(chimsim_variant));
                            if icon_label_button(
                                ui,
                                pal,
                                BtnTone::Primary,
                                Some(VectorIcon::Download),
                                &lbl,
                                32.0,
                                0.0,
                                false,
                            )
                            .clicked()
                            {
                                action = Some(CardAction::InstallOrUpdate);
                            }
                        } else if icon_label_button(
                            ui,
                            pal,
                            BtnTone::Secondary,
                            None,
                            "Reinstall",
                            32.0,
                            0.0,
                            false,
                        )
                        .clicked()
                        {
                            action = Some(CardAction::InstallOrUpdate);
                        }
                    } else if icon_label_button(
                        ui,
                        pal,
                        BtnTone::Primary,
                        Some(VectorIcon::Download),
                        "Install Lab",
                        32.0,
                        0.0,
                        matches!(phase, AppPhase::Checking),
                    )
                    .clicked()
                    {
                        action = Some(CardAction::InstallOrUpdate);
                    }

                    if icon_label_button(
                        ui,
                        pal,
                        BtnTone::Secondary,
                        None,
                        "Check Update",
                        32.0,
                        0.0,
                        matches!(phase, AppPhase::Checking),
                    )
                    .clicked()
                    {
                        action = Some(CardAction::Check);
                    }

                    if let Some(inst) = &installed {
                        if let Some(parent) = inst.path.parent().filter(|p| p.is_dir()) {
                            if icon_label_button(
                                ui,
                                pal,
                                BtnTone::Secondary,
                                None,
                                "Open Folder",
                                32.0,
                                0.0,
                                false,
                            )
                            .clicked()
                            {
                                open_url_or_folder(&parent.to_string_lossy());
                            }
                        }
                    }

                    if let Some(rel) = &release {
                        if icon_label_button(
                            ui,
                            pal,
                            BtnTone::Secondary,
                            Some(VectorIcon::External),
                            "Release",
                            32.0,
                            0.0,
                            false,
                        )
                        .clicked()
                        {
                            if let Ok(url) = validate_https_url(&rel.html_url) {
                                open_url_or_folder(&url);
                            }
                        }
                    }

                    if installed.as_ref().is_some_and(|i| i.writable) {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_label_button(
                                ui,
                                pal,
                                BtnTone::DangerSubtle,
                                None,
                                "Uninstall",
                                32.0,
                                0.0,
                                false,
                            )
                            .clicked()
                            {
                                action = Some(CardAction::Uninstall);
                            }
                        });
                    }
                });
            });

        if close_requested || modal_resp.should_close() {
            self.modal = None;
        }
        if refresh_changelog {
            self.spawn_fetch_changelog(ctx, id, true);
        }
        if let Some(act) = action {
            self.handle_card_action(ctx, id, act);
        }
    }

    fn render_settings_modal(&mut self, ctx: &egui::Context, pal: &Palette) {
        let modal_w = (ctx.screen_rect().width() - 48.0).clamp(380.0, 520.0);
        let mut close_requested = false;
        let mut trigger_self_check = false;
        let mut trigger_self_apply = false;
        let mut trigger_self_cancel = false;
        let mut apply_dir: Option<PathBuf> = None;
        let mut changed_settings = false;

        let self_writable = self_update_writable();
        let pkg_kind = if is_running_appimage() {
            "AppImage"
        } else {
            "Binary"
        };
        let self_target = resolve_self_target().ok().map(|(p, _)| shorten_home(&p));
        let self_phase = self.self_update.clone();

        let modal_resp = Modal::new(Id::new("settings_modal"))
            .backdrop_color(pal.scrim)
            .frame(modal_frame(pal, pal.primary))
            .show(ctx, |ui| {
                ui.set_width(modal_w);

                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            RichText::new("Observatory Settings")
                                .font(font_semibold(17.0))
                                .color(pal.text_primary),
                        );
                        ui.label(
                            RichText::new("Appearance, installation prefix, and launcher updates")
                                .font(font_regular(12.5))
                                .color(pal.text_secondary),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if icon_only_button(ui, pal, BtnTone::Ghost, VectorIcon::Close, 28.0, 12.0)
                            .on_hover_text("Close (Esc)")
                            .clicked()
                        {
                            close_requested = true;
                        }
                    });
                });

                ui.add_space(16.0);

                section_heading(ui, pal, "Studio Theme");
                ui.add_space(6.0);
                Frame::new()
                    .fill(pal.bg_inset)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::same(3))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.columns(4, |cols| {
                            let themes = [
                                (ThemeMode::Obsidian, "Obsidian"),
                                (ThemeMode::Blueprint, "Blueprint"),
                                (ThemeMode::Paper, "Paper"),
                                (ThemeMode::System, "System"),
                            ];
                            for (i, (mode, label)) in themes.into_iter().enumerate() {
                                let active = self.state.settings.theme == mode;
                                cols[i].vertical_centered_justified(|ui| {
                                    if segmented_btn_full(ui, pal, label, active).clicked()
                                        && !active
                                    {
                                        self.state.settings.theme = mode;
                                        changed_settings = true;
                                    }
                                });
                            }
                        });
                    });

                ui.add_space(16.0);

                section_heading(ui, pal, "Default Install Directory");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let apply_w = 72.0;
                    let input_w = (ui.available_width() - apply_w - 8.0).max(160.0);

                    let enter_pressed = Frame::new()
                        .fill(pal.bg_inset)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 0))
                        .show(ui, |ui| {
                            ui.set_height(32.0);
                            ui.set_width(input_w - 20.0);
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let resp = ui.add_sized(
                                    Vec2::new(ui.available_width(), 20.0),
                                    TextEdit::singleline(&mut self.install_dir_input)
                                        .frame(false)
                                        .vertical_align(Align::Center)
                                        .font(font_mono(12.0)),
                                );
                                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            })
                            .inner
                        })
                        .inner;

                    let clicked = icon_label_button_sized(
                        ui,
                        pal,
                        BtnTone::Secondary,
                        None,
                        "Apply",
                        Vec2::new(apply_w, 32.0),
                        0.0,
                        false,
                    )
                    .clicked();

                    if clicked || enter_pressed {
                        let trimmed = self.install_dir_input.trim();
                        if !trimmed.is_empty() {
                            apply_dir = Some(PathBuf::from(trimmed));
                        }
                    }
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for preset in build_dir_presets() {
                        if chip_button(ui, pal, preset.label, true).clicked() {
                            self.install_dir_input = preset.path.to_string_lossy().into_owned();
                            apply_dir = Some(preset.path);
                        }
                    }
                    if chip_button(ui, pal, "Open Folder", false).clicked() {
                        let dir = &self.state.settings.install_dir;
                        if dir.is_dir() {
                            open_url_or_folder(&dir.to_string_lossy());
                        }
                    }
                });

                ui.add_space(16.0);

                section_heading(ui, pal, "Preferences");
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if !cfg!(target_os = "macos") {
                        let desktop_label = if cfg!(windows) {
                            "Create Start Menu shortcuts"
                        } else {
                            "Create desktop menu entries and icons"
                        };
                        if styled_checkbox(
                            ui,
                            pal,
                            &mut self.state.settings.desktop_integration,
                            desktop_label,
                        ) {
                            changed_settings = true;
                        }
                    }
                    if styled_checkbox(
                        ui,
                        pal,
                        &mut self.state.settings.auto_check_on_start,
                        "Check for updates on startup",
                    ) {
                        changed_settings = true;
                    }
                    if styled_checkbox(
                        ui,
                        pal,
                        &mut self.state.settings.auto_update_launcher,
                        "Auto-update launcher in background",
                    ) {
                        changed_settings = true;
                    }
                });

                ui.add_space(16.0);
                draw_divider(ui, pal);
                ui.add_space(14.0);

                section_heading(ui, pal, "Launcher Self-Update");
                ui.add_space(6.0);
                Frame::new()
                    .fill(pal.bg_inset)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let info_line = match &self_target {
                            Some(t) => format!("v{} ({}) · {}", LAUNCHER_VERSION, pkg_kind, t),
                            None => format!("v{} ({})", LAUNCHER_VERSION, pkg_kind),
                        };
                        ui.label(
                            RichText::new(info_line)
                                .font(font_mono(11.5))
                                .color(pal.text_secondary),
                        );
                        if !self_writable {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Install location is read-only for self-update.")
                                    .font(font_regular(11.5))
                                    .color(pal.text_muted),
                            );
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            match &self_phase {
                                SelfUpdatePhase::Idle => {
                                    if icon_label_button(
                                        ui,
                                        pal,
                                        BtnTone::Accent(pal.primary),
                                        Some(VectorIcon::Sync),
                                        "Check Launcher Update",
                                        28.0,
                                        0.0,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        trigger_self_check = true;
                                    }
                                }
                                SelfUpdatePhase::Checking => {
                                    ui.label(
                                        RichText::new("Checking GitHub releases...")
                                            .font(font_regular(12.0))
                                            .color(pal.busy),
                                    );
                                }
                                SelfUpdatePhase::UpToDate(v) => {
                                    ui.label(
                                        RichText::new(format!("Up to date (v{})", v))
                                            .font(font_medium(12.0))
                                            .color(pal.ok),
                                    );
                                    if icon_label_button(
                                        ui,
                                        pal,
                                        BtnTone::Secondary,
                                        None,
                                        "Recheck",
                                        28.0,
                                        0.0,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        trigger_self_check = true;
                                    }
                                }
                                SelfUpdatePhase::Available(rel) => {
                                    if self_writable {
                                        let lbl = format!("Update to v{} & Restart", rel.version);
                                        if icon_label_button(
                                            ui,
                                            pal,
                                            BtnTone::Primary,
                                            Some(VectorIcon::Download),
                                            &lbl,
                                            28.0,
                                            0.0,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            trigger_self_apply = true;
                                        }
                                    } else {
                                        let lbl = format!("Open v{} Release", rel.version);
                                        if icon_label_button(
                                            ui,
                                            pal,
                                            BtnTone::Secondary,
                                            Some(VectorIcon::External),
                                            &lbl,
                                            28.0,
                                            0.0,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            if let Ok(url) = validate_https_url(&rel.html_url) {
                                                open_url_or_folder(&url);
                                            }
                                        }
                                    }
                                }
                                SelfUpdatePhase::Downloading {
                                    downloaded, total, ..
                                } => {
                                    let txt = if *total > 0 {
                                        format!(
                                            "{} / {}",
                                            format_bytes(*downloaded),
                                            format_bytes(*total)
                                        )
                                    } else {
                                        format!("{}...", format_bytes(*downloaded))
                                    };
                                    ui.label(
                                        RichText::new(txt)
                                            .font(font_mono(11.5))
                                            .color(pal.primary),
                                    );
                                    if icon_label_button(
                                        ui,
                                        pal,
                                        BtnTone::Secondary,
                                        None,
                                        "Cancel",
                                        28.0,
                                        0.0,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        trigger_self_cancel = true;
                                    }
                                }
                                SelfUpdatePhase::Ready { version, .. } => {
                                    let lbl = format!("Restart to Apply v{}", version);
                                    if icon_label_button(
                                        ui,
                                        pal,
                                        BtnTone::Primary,
                                        None,
                                        &lbl,
                                        28.0,
                                        0.0,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        trigger_self_apply = true;
                                    }
                                }
                                SelfUpdatePhase::Error(msg) => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(msg)
                                                .font(font_regular(12.0))
                                                .color(pal.err),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(msg);
                                    if icon_label_button(
                                        ui,
                                        pal,
                                        BtnTone::Secondary,
                                        None,
                                        "Retry",
                                        28.0,
                                        0.0,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        trigger_self_check = true;
                                    }
                                }
                            }
                        });
                    });
            });

        if let Some(dir) = apply_dir {
            if dir != self.state.settings.install_dir {
                self.state.settings.install_dir = dir;
                self.rescan();
            }
        } else if changed_settings {
            self.persist();
        }
        if trigger_self_check {
            self.spawn_self_check(ctx);
        }
        if trigger_self_apply {
            self.trigger_self_update_action(ctx, true);
        }
        if trigger_self_cancel {
            if let Some(flag) = &self.self_cancel {
                flag.store(true, AtomicOrdering::Relaxed);
            }
        }
        if close_requested || modal_resp.should_close() {
            self.modal = None;
        }
    }

    fn render_frame(&mut self, ctx: &egui::Context) {
        self.drain_events(ctx);

        if !self.initial_check_triggered {
            self.initial_check_triggered = true;
            if self.state.settings.auto_check_on_start {
                for id in AppId::ALL {
                    self.spawn_check_app(ctx, id);
                }
                self.spawn_self_check(ctx);
            }
        }

        let theme = self.resolve_theme(ctx);
        let pal = Palette::for_theme(theme);
        if self.last_applied_theme != Some(theme) {
            apply_visuals(ctx, &pal);
            self.last_applied_theme = Some(theme);
        }

        self.render_top_bar(ctx, &pal);
        self.render_bottom_bar(ctx, &pal);

        let visible = self.visible_apps();

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(pal.bg_canvas)
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                paint_physics_backdrop(ui.painter(), ui.max_rect(), &pal);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let avail = ui.available_width();
                        let content_w = (avail - 44.0).clamp(320.0, MAX_CONTENT_WIDTH);
                        let side_pad = ((avail - content_w) * 0.5).max(22.0);

                        Frame::new()
                            .inner_margin(Margin {
                                left: side_pad as i8,
                                right: side_pad as i8,
                                top: 16,
                                bottom: 16,
                            })
                            .show(ui, |ui| {
                                ui.set_width(content_w);
                                self.render_self_update_banner(ctx, ui, &pal);
                                self.render_toolbar(ctx, ui, &pal, visible.len());
                                match self.state.settings.view {
                                    ViewMode::Grid => self.render_grid(ctx, ui, &pal, &visible),
                                    ViewMode::Table => self.render_table(ctx, ui, &pal, &visible),
                                }
                            });
                    });
            });

        self.render_modal(ctx, &pal);

        if self.any_busy() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.render_frame(ctx);
    }
}

fn render_app_card(
    ui: &mut egui::Ui,
    pal: &Palette,
    app: &AppRuntime,
    chimsim_variant: ChimSimVariant,
    width: f32,
    height: f32,
) -> Option<CardAction> {
    let mut action: Option<CardAction> = None;
    let accent = pal.app_accent(app.meta.accent_rgb);

    ui.allocate_ui(Vec2::new(width, height), |ui| {
        let (card_rect, card_resp) =
            ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
        let card_resp = card_resp.on_hover_cursor(CursorIcon::PointingHand);
        let hovered = ui.rect_contains_pointer(card_rect);

        let border_color = if app.has_update() {
            pal.blend(pal.border, pal.warn, if hovered { 0.85 } else { 0.55 })
        } else if hovered {
            pal.blend(pal.border_strong, accent, 0.58)
        } else {
            pal.border
        };
        let fill_color = if hovered {
            pal.blend(pal.bg_surface_hover, accent, 0.03)
        } else {
            pal.bg_surface
        };

        ui.painter().rect(
            card_rect,
            CornerRadius::same(10),
            fill_color,
            Stroke::new(1.0_f32, border_color),
            StrokeKind::Inside,
        );

        // Crisp 2px colored accent rule along the card top edge
        let top_stripe = Rect::from_min_max(
            Pos2::new(card_rect.min.x + 12.0, card_rect.min.y + 1.0),
            Pos2::new(card_rect.max.x - 12.0, card_rect.min.y + 3.0),
        );
        ui.painter().rect_filled(
            top_stripe,
            CornerRadius::same(1),
            accent.gamma_multiply(if hovered { 0.92 } else { 0.62 }),
        );

        let inner = card_rect.shrink2(Vec2::new(16.0, 14.0));
        let footer_h = 32.0;
        let body_rect = Rect::from_min_max(
            inner.min,
            Pos2::new(inner.max.x, inner.max.y - footer_h - 10.0),
        );
        let footer_rect = Rect::from_min_max(
            Pos2::new(inner.min.x, inner.max.y - footer_h),
            inner.max,
        );

        // Upper content
        ui.allocate_new_ui(
            egui::UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
            |ui| {
                ui.shrink_clip_rect(body_rect);

                // Top instrument strip: colored LAB badge + discipline + GitHub link
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    accent_pill(ui, pal, &format!("LAB {}", app.meta.index_label), accent);
                    ui.add(
                        egui::Label::new(
                            RichText::new(app.meta.discipline)
                                .font(font_mono(9.5))
                                .color(pal.text_muted),
                        )
                        .truncate(),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if icon_only_button(
                            ui,
                            pal,
                            BtnTone::Ghost,
                            VectorIcon::External,
                            22.0,
                            11.5,
                        )
                        .on_hover_text(format!("Open {}", app.meta.github_repo))
                        .clicked()
                        {
                            open_url_or_folder(app.meta.github_url);
                        }
                        if app.is_running() {
                            status_pill(ui, pal, "RUNNING", pal.ok);
                        }
                    });
                });

                ui.add_space(10.0);

                // Icon housing + Two-tone Title + Tagline + Engine
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if paint_app_icon_tile(ui, pal, app, 54.0, 11).clicked() {
                        action = Some(CardAction::OpenDetails);
                    }

                    let text_w = (inner.width() - 54.0 - 12.0).max(120.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(text_w, 58.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if render_two_tone_title(ui, pal, app.meta, accent, 16.5).clicked() {
                                action = Some(CardAction::OpenDetails);
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(app.meta.tagline)
                                        .font(font_regular(12.2))
                                        .color(pal.text_secondary),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(app.meta.engine_label)
                                        .font(font_mono(10.5))
                                        .color(pal.text_muted),
                                )
                                .truncate(),
                            )
                            .on_hover_text(app.meta.engine_label);
                        },
                    );
                });

                ui.add_space(10.0);

                // Status badge + Version summary + Error
                if let AppPhase::Error(err_msg) = &app.phase {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        render_status_pill(ui, pal, app.status());
                        ui.add(
                            egui::Label::new(
                                RichText::new(err_msg)
                                    .font(font_regular(11.0))
                                    .color(pal.err),
                            )
                            .truncate(),
                        )
                        .on_hover_text(err_msg);
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        render_status_pill(ui, pal, app.status());
                        let summary = format_version_summary(
                            app.installed.as_ref(),
                            app.release.as_ref(),
                            &app.phase,
                        );
                        let sum_color = if app.has_update() {
                            pal.warn
                        } else if app.installed.is_some() {
                            pal.text_secondary
                        } else {
                            pal.text_muted
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(summary).font(font_mono(11.0)).color(sum_color),
                            )
                            .truncate(),
                        );
                        if app.meta.id == AppId::ChimSim {
                            if let Some(inst_var) = app.installed.as_ref().and_then(|i| i.variant)
                            {
                                inline_mono_badge(ui, pal, variant_short_label(inst_var));
                            }
                        }
                    });
                }
            },
        );

        // Footer action bar pinned cleanly to bottom
        ui.allocate_new_ui(
            egui::UiBuilder::new()
                .max_rect(footer_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                match &app.phase {
                    AppPhase::Downloading { downloaded, total } => {
                        let cancel_w = 32.0;
                        let prog_w = (footer_rect.width() - cancel_w - 6.0).max(80.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(prog_w, 32.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 5.0;
                                ui.horizontal(|ui| {
                                    let label = if *total > 0 {
                                        format!(
                                            "{} / {}",
                                            format_bytes(*downloaded),
                                            format_bytes(*total)
                                        )
                                    } else {
                                        format!("{}...", format_bytes(*downloaded))
                                    };
                                    ui.label(
                                        RichText::new(label)
                                            .font(font_mono(11.0))
                                            .color(pal.text_secondary),
                                    );
                                    if *total > 0 {
                                        let pct = ((*downloaded as f32 / *total as f32) * 100.0)
                                            .min(100.0)
                                            as u32;
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!("{}%", pct))
                                                        .font(font_mono(11.0))
                                                        .color(accent),
                                                );
                                            },
                                        );
                                    }
                                });
                                let frac = (*total > 0)
                                    .then(|| (*downloaded as f32 / *total as f32).clamp(0.0, 1.0));
                                paint_progress_bar(ui, pal, prog_w, 6.0, frac, accent);
                            },
                        );

                        if icon_only_button(
                            ui,
                            pal,
                            BtnTone::Secondary,
                            VectorIcon::Close,
                            32.0,
                            11.0,
                        )
                        .on_hover_text("Cancel download")
                        .clicked()
                        {
                            action = Some(CardAction::Cancel);
                        }
                    }
                    AppPhase::Installing => {
                        let w = footer_rect.width();
                        ui.allocate_ui_with_layout(
                            Vec2::new(w, 32.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 5.0;
                                ui.label(
                                    RichText::new("DEPLOYING BINARY...")
                                        .font(font_mono(11.0))
                                        .color(pal.busy),
                                );
                                paint_progress_bar(ui, pal, w, 6.0, None, pal.busy);
                            },
                        );
                    }
                    _ => {
                        let more_w = 32.0;
                        let variant_w = if app.meta.id == AppId::ChimSim {
                            66.0
                        } else {
                            0.0
                        };
                        let gaps = if variant_w > 0.0 { 12.0 } else { 6.0 };
                        let primary_w =
                            (footer_rect.width() - more_w - variant_w - gaps).max(90.0);

                        let (label, tone, act, disabled) =
                            primary_action_spec(pal, app, chimsim_variant, false);
                        let lead_icon = match act {
                            CardAction::Launch => Some(VectorIcon::Play),
                            CardAction::InstallOrUpdate if !disabled => Some(VectorIcon::Download),
                            _ => None,
                        };

                        if icon_label_button_sized(
                            ui,
                            pal,
                            tone,
                            lead_icon,
                            &label,
                            Vec2::new(primary_w, 32.0),
                            0.0,
                            disabled,
                        )
                        .clicked()
                        {
                            action = Some(act);
                        }

                        if app.meta.id == AppId::ChimSim {
                            if let Some(v) = render_variant_menu_btn(
                                ui,
                                pal,
                                chimsim_variant,
                                "card_var",
                                32.0,
                            ) {
                                action = Some(CardAction::SetChimSimVariant(v));
                            }
                        }

                        if let Some(act) =
                            render_overflow_menu_btn(ui, pal, app, chimsim_variant, "card", 32.0)
                        {
                            action = Some(act);
                        }
                    }
                }
            },
        );

        if action.is_none() && card_resp.clicked() {
            action = Some(CardAction::OpenDetails);
        }
    });

    action
}

fn render_two_tone_title(
    ui: &mut egui::Ui,
    pal: &Palette,
    meta: &AppMeta,
    accent: Color32,
    size: f32,
) -> Response {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        meta.title_prefix,
        0.0,
        egui::TextFormat {
            font_id: font_semibold(size),
            color: pal.text_primary,
            ..Default::default()
        },
    );
    job.append(
        meta.title_accent,
        0.0,
        egui::TextFormat {
            font_id: font_semibold(size),
            color: accent,
            ..Default::default()
        },
    );
    ui.add(egui::Label::new(job).truncate().sense(Sense::click()))
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("View details and release notes")
}

fn primary_action_spec(
    pal: &Palette,
    app: &AppRuntime,
    chimsim_variant: ChimSimVariant,
    compact: bool,
) -> (String, BtnTone, CardAction, bool) {
    let accent = pal.app_accent(app.meta.accent_rgb);
    let checking = matches!(app.phase, AppPhase::Checking);
    match app.status() {
        AppStatus::NotInstalled => {
            if checking {
                (
                    "Syncing...".to_string(),
                    BtnTone::Secondary,
                    CardAction::Check,
                    true,
                )
            } else {
                (
                    if compact { "Install" } else { "Install Lab" }.to_string(),
                    BtnTone::Primary,
                    CardAction::InstallOrUpdate,
                    false,
                )
            }
        }
        AppStatus::UpdateAvailable => {
            let label = if compact {
                "Update".to_string()
            } else if let Some(rel) = &app.release {
                format!("Update to v{}", rel.version)
            } else {
                "Update".to_string()
            };
            (label, BtnTone::Warn, CardAction::InstallOrUpdate, false)
        }
        AppStatus::Error if app.installed.is_none() => (
            if compact { "Retry" } else { "Retry Sync" }.to_string(),
            BtnTone::DangerSubtle,
            CardAction::Check,
            false,
        ),
        _ if app.has_variant_mismatch(chimsim_variant) => {
            if checking {
                (
                    "Syncing...".to_string(),
                    BtnTone::Secondary,
                    CardAction::Check,
                    true,
                )
            } else {
                (
                    format!("Install {}", variant_short_label(chimsim_variant)),
                    BtnTone::Primary,
                    CardAction::InstallOrUpdate,
                    false,
                )
            }
        }
        _ => (
            if compact { "Launch" } else { "Launch Lab" }.to_string(),
            BtnTone::Accent(accent),
            CardAction::Launch,
            false,
        ),
    }
}

fn render_variant_menu_btn(
    ui: &mut egui::Ui,
    pal: &Palette,
    current: ChimSimVariant,
    salt: &str,
    height: f32,
) -> Option<ChimSimVariant> {
    let popup_id = Id::new((salt, "chimsim_variant"));
    let btn = dropdown_button(ui, pal, variant_short_label(current), height)
        .on_hover_text("Choose ChimSim build image");
    if btn.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }

    let mut picked = None;
    egui::popup_below_widget(
        ui,
        popup_id,
        &btn,
        PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(172.0);
            for (v, desc) in [
                (ChimSimVariant::Ai, "AI  ·  Local Qwen2.5"),
                (ChimSimVariant::NoAi, "No AI  ·  Pure Rust"),
            ] {
                if menu_row(ui, pal, desc, current == v, false).clicked() {
                    picked = Some(v);
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        },
    );
    picked
}

fn render_overflow_menu_btn(
    ui: &mut egui::Ui,
    pal: &Palette,
    app: &AppRuntime,
    chimsim_variant: ChimSimVariant,
    salt: &str,
    size: f32,
) -> Option<CardAction> {
    let popup_id = Id::new((salt, "menu", app.meta.slug));
    let btn = icon_only_button(ui, pal, BtnTone::Secondary, VectorIcon::More, size, 14.0)
        .on_hover_text("More options");
    if btn.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }

    let mut picked = None;
    let variant_mismatch = app.has_variant_mismatch(chimsim_variant);
    let install_label = if app.installed.is_none() {
        "Install Lab".to_string()
    } else if app.has_update() {
        "Install Update".to_string()
    } else if variant_mismatch {
        format!("Install {}", variant_short_label(chimsim_variant))
    } else {
        "Reinstall / Repair".to_string()
    };

    egui::popup_below_widget(
        ui,
        popup_id,
        &btn,
        PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(188.0);
            if app.installed.is_some() && variant_mismatch {
                if menu_row(ui, pal, "Launch Installed Build", false, false).clicked() {
                    picked = Some(CardAction::Launch);
                    ui.memory_mut(|m| m.close_popup());
                }
            }
            if menu_row(ui, pal, "Details & Release Notes", false, false).clicked() {
                picked = Some(CardAction::OpenDetails);
                ui.memory_mut(|m| m.close_popup());
            }
            if menu_row(ui, pal, "Check for Updates", false, false).clicked() {
                picked = Some(CardAction::Check);
                ui.memory_mut(|m| m.close_popup());
            }
            if menu_row(ui, pal, &install_label, false, false).clicked() {
                picked = Some(CardAction::InstallOrUpdate);
                ui.memory_mut(|m| m.close_popup());
            }
            if let Some(inst) = &app.installed {
                if let Some(parent) = inst.path.parent().filter(|p| p.is_dir()) {
                    if menu_row(ui, pal, "Open Install Folder", false, false).clicked() {
                        open_url_or_folder(&parent.to_string_lossy());
                        ui.memory_mut(|m| m.close_popup());
                    }
                }
            }
            if menu_row(ui, pal, "Open GitHub Repository", false, false).clicked() {
                open_url_or_folder(app.meta.github_url);
                ui.memory_mut(|m| m.close_popup());
            }
            if app.installed.as_ref().is_some_and(|i| i.writable) {
                ui.add_space(4.0);
                draw_divider(ui, pal);
                ui.add_space(4.0);
                if menu_row(ui, pal, "Uninstall", false, true).clicked() {
                    picked = Some(CardAction::Uninstall);
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        },
    );
    picked
}

fn render_empty_state(ui: &mut egui::Ui, pal: &Palette) {
    Frame::new()
        .fill(pal.bg_surface)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(24, 42))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("No physics instruments match the current filter.")
                        .font(font_semibold(14.0))
                        .color(pal.text_primary),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Try clearing the search query or switching filter tabs.")
                        .font(font_regular(12.5))
                        .color(pal.text_muted),
                );
            });
        });
}

// ---------------------------------------------------------------------------
// Styled primitives, physics backdrop, & vector icons
// ---------------------------------------------------------------------------

fn paint_physics_backdrop(painter: &egui::Painter, rect: Rect, pal: &Palette) {
    let minor = 44.0_f32;
    let major = minor * 4.0_f32;

    let mut x = (rect.min.x / minor).ceil() * minor;
    while x < rect.max.x {
        let is_major = ((x - rect.min.x).abs() % major) < minor * 0.5;
        painter.line_segment(
            [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
            Stroke::new(
                1.0_f32,
                if is_major {
                    pal.grid_major
                } else {
                    pal.grid_minor
                },
            ),
        );
        x += minor;
    }

    let mut y = (rect.min.y / minor).ceil() * minor;
    while y < rect.max.y {
        let is_major = ((y - rect.min.y).abs() % major) < minor * 0.5;
        painter.line_segment(
            [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
            Stroke::new(
                1.0_f32,
                if is_major {
                    pal.grid_major
                } else {
                    pal.grid_minor
                },
            ),
        );
        y += minor;
    }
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
            Stroke::new(1.3_f32, accent.gamma_multiply(0.9)),
        ));
    }
    painter.circle_filled(c, 3.2_f32, core);
}

fn paint_app_icon_tile(
    ui: &mut egui::Ui,
    pal: &Palette,
    app: &AppRuntime,
    size: f32,
    radius: u8,
) -> Response {
    paint_icon_box(ui, pal, app.icon.as_ref(), app.meta.accent_rgb, size, radius)
        .on_hover_cursor(CursorIcon::PointingHand)
}

fn paint_icon_box(
    ui: &mut egui::Ui,
    pal: &Palette,
    tex: Option<&TextureHandle>,
    accent_rgb: [u8; 3],
    size: f32,
    radius: u8,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let accent = pal.app_accent(accent_rgb);
    let bg = if pal.theme.is_dark() {
        Color32::from_rgb(10, 14, 22)
    } else {
        pal.blend(pal.bg_inset, accent, 0.08)
    };
    let border = accent.gamma_multiply(0.5);
    ui.painter().rect(
        rect,
        CornerRadius::same(radius),
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    if let Some(t) = tex {
        let pad = (size * 0.08).round().max(2.0);
        ui.painter().image(
            t.id(),
            rect.shrink(pad),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    resp
}

fn accent_pill(ui: &mut egui::Ui, pal: &Palette, label: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_mono(10.0), color);
    let w = galley.size().x + 14.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 19.0), Sense::hover());
    let bg = pal.blend(
        pal.bg_surface,
        color,
        if pal.theme.is_dark() { 0.18 } else { 0.12 },
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        bg,
        Stroke::new(1.0_f32, color.gamma_multiply(0.55)),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        color,
    );
}

fn render_status_pill(ui: &mut egui::Ui, pal: &Palette, status: AppStatus) {
    match status {
        AppStatus::UpToDate => status_pill(ui, pal, "OPERATIONAL", pal.ok),
        AppStatus::UpdateAvailable => status_pill(ui, pal, "UPDATE READY", pal.warn),
        AppStatus::NotInstalled => status_pill(ui, pal, "AVAILABLE", pal.info),
        AppStatus::Downloading => status_pill(ui, pal, "STREAMING", pal.busy),
        AppStatus::Installing => status_pill(ui, pal, "DEPLOYING", pal.busy),
        AppStatus::Error => status_pill(ui, pal, "SYNC ERROR", pal.err),
    }
}

fn status_pill(ui: &mut egui::Ui, pal: &Palette, label: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_mono(9.5), color);
    let w = 8.0 + 5.5 + 5.0 + galley.size().x + 8.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 21.0), Sense::hover());
    let bg = pal.blend(
        pal.bg_surface,
        color,
        if pal.theme.is_dark() { 0.15 } else { 0.11 },
    );
    let border = color.gamma_multiply(0.45);
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    ui.painter()
        .circle_filled(Pos2::new(rect.min.x + 10.5, rect.center().y), 2.7, color);
    ui.painter().galley(
        Pos2::new(
            rect.min.x + 18.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        color,
    );
}

fn inline_mono_badge(ui: &mut egui::Ui, pal: &Palette, label: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_mono(10.0), pal.primary);
    let w = galley.size().x + 10.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        pal.blend(pal.bg_inset, pal.primary, 0.14),
        Stroke::new(1.0_f32, pal.primary.gamma_multiply(0.4)),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        pal.primary,
    );
}

fn filter_tab_button(
    ui: &mut egui::Ui,
    pal: &Palette,
    label: &str,
    count: usize,
    active: bool,
    accent: Color32,
    highlight_warn: bool,
) -> Response {
    let fg = if active {
        pal.primary_fg
    } else if highlight_warn {
        pal.warn
    } else {
        pal.text_secondary
    };
    let label_galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_medium(12.0), fg);
    let count_str = count.to_string();
    let count_galley = ui.painter().layout_no_wrap(
        count_str,
        font_mono(10.5),
        if active {
            pal.primary_fg
        } else if highlight_warn {
            pal.warn
        } else {
            pal.text_muted
        },
    );
    let pill_w = (count_galley.size().x + 10.0).max(18.0);
    let w = 10.0 + label_galley.size().x + 6.0 + pill_w + 8.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (fill, stroke) = if active {
        (accent, Stroke::NONE)
    } else if resp.hovered() {
        (pal.bg_control_hover, Stroke::new(1.0_f32, pal.border))
    } else {
        (pal.bg_control, Stroke::new(1.0_f32, pal.border_subtle))
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        stroke,
        StrokeKind::Inside,
    );

    let label_pos = Pos2::new(
        rect.min.x + 10.0,
        rect.center().y - label_galley.size().y * 0.5,
    );
    let label_w = label_galley.size().x;
    ui.painter().galley(label_pos, label_galley, fg);

    let pill_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + 10.0 + label_w + 6.0 + pill_w * 0.5, rect.center().y),
        Vec2::new(pill_w, 17.0),
    );
    let pill_bg = if active {
        Color32::from_black_alpha(42)
    } else if highlight_warn {
        pal.blend(pal.bg_inset, pal.warn, 0.24)
    } else {
        pal.bg_inset
    };
    ui.painter()
        .rect_filled(pill_rect, CornerRadius::same(4), pill_bg);
    let count_pos = Pos2::new(
        pill_rect.center().x - count_galley.size().x * 0.5,
        pill_rect.center().y - count_galley.size().y * 0.5,
    );
    ui.painter().galley(count_pos, count_galley, pal.text_muted);

    resp
}

fn view_switcher(ui: &mut egui::Ui, pal: &Palette, current: ViewMode) -> Option<ViewMode> {
    let items = [
        (ViewMode::Grid, VectorIcon::Grid, "Cards"),
        (ViewMode::Table, VectorIcon::Table, "Table"),
    ];
    let widths: [f32; 2] = items.map(|(_, _, label)| {
        let g = ui
            .painter()
            .layout_no_wrap(label.to_string(), font_medium(12.0), pal.text_primary);
        10.0 + 18.0 + g.size().x + 10.0
    });
    let pad = 3.0;
    let gap = 2.0;
    let total_w = pad * 2.0 + widths[0] + gap + widths[1];
    let (outer, _) = ui.allocate_exact_size(Vec2::new(total_w, 32.0), Sense::hover());
    ui.painter().rect(
        outer,
        CornerRadius::same(7),
        pal.bg_inset,
        Stroke::new(1.0_f32, pal.border),
        StrokeKind::Inside,
    );

    let mut chosen = None;
    let mut x = outer.min.x + pad;
    for (idx, (mode, icon, label)) in items.into_iter().enumerate() {
        let w = widths[idx];
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer.min.y + pad), Vec2::new(w, 26.0));
        let resp = ui
            .interact(seg_rect, ui.id().with(("view_seg", idx)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let active = current == mode;
        let fg = if active {
            pal.primary_fg
        } else {
            pal.text_secondary
        };
        let fill = if active {
            pal.primary
        } else if resp.hovered() {
            pal.bg_control_hover
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect(
            seg_rect,
            CornerRadius::same(5),
            fill,
            Stroke::NONE,
            StrokeKind::Inside,
        );
        let ir = Rect::from_center_size(
            Pos2::new(seg_rect.min.x + 16.5, seg_rect.center().y),
            Vec2::splat(13.0),
        );
        paint_vector_icon(ui.painter(), ir, icon, fg, 0.0);
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), font_medium(12.0), fg);
        ui.painter().galley(
            Pos2::new(
                seg_rect.min.x + 28.0,
                seg_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
        if resp.clicked() && !active {
            chosen = Some(mode);
        }
        x += w + gap;
    }
    chosen
}

fn segmented_btn(
    ui: &mut egui::Ui,
    pal: &Palette,
    icon: Option<VectorIcon>,
    label: &str,
    active: bool,
) -> Response {
    let fg = if active {
        pal.primary_fg
    } else {
        pal.text_secondary
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_medium(12.0), fg);
    let icon_w = if icon.is_some() { 13.0 + 5.0 } else { 0.0 };
    let w = 10.0 + icon_w + galley.size().x + 10.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let fill = if active {
        pal.primary
    } else if resp.hovered() {
        pal.bg_control_hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        fill,
        Stroke::NONE,
        StrokeKind::Inside,
    );

    let mut x = rect.min.x + 10.0;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(x + 6.5, rect.center().y), Vec2::splat(13.0));
        paint_vector_icon(ui.painter(), ir, ic, fg, 0.0);
        x += 18.0;
    }
    ui.painter().galley(
        Pos2::new(x, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    resp
}

fn segmented_btn_full(ui: &mut egui::Ui, pal: &Palette, label: &str, active: bool) -> Response {
    let fg = if active {
        pal.primary_fg
    } else {
        pal.text_secondary
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_medium(12.0), fg);
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let fill = if active {
        pal.primary
    } else if resp.hovered() {
        pal.bg_control_hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        fill,
        Stroke::NONE,
        StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );
    resp
}

#[allow(clippy::too_many_arguments)]
fn icon_label_button(
    ui: &mut egui::Ui,
    pal: &Palette,
    tone: BtnTone,
    icon: Option<VectorIcon>,
    label: &str,
    height: f32,
    icon_angle: f32,
    disabled: bool,
) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_medium(12.5), Color32::WHITE);
    let icon_w = if icon.is_some() { 14.0 + 6.0 } else { 0.0 };
    let w = (12.0 + icon_w + galley.size().x + 12.0).max(58.0);
    icon_label_button_sized(
        ui,
        pal,
        tone,
        icon,
        label,
        Vec2::new(w, height),
        icon_angle,
        disabled,
    )
}

#[allow(clippy::too_many_arguments)]
fn icon_label_button_sized(
    ui: &mut egui::Ui,
    pal: &Palette,
    tone: BtnTone,
    icon: Option<VectorIcon>,
    label: &str,
    size: Vec2,
    icon_angle: f32,
    disabled: bool,
) -> Response {
    let sense = if disabled {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let resp = if disabled {
        resp
    } else {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    };

    let (fill, border, fg) = button_colors(
        pal,
        tone,
        resp.hovered(),
        resp.is_pointer_button_down_on(),
        disabled,
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );

    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_medium(12.5), fg);
    let icon_size = 13.0;
    let gap = 6.0;
    let total_w = if icon.is_some() {
        icon_size + gap + galley.size().x
    } else {
        galley.size().x
    };
    let mut x = rect.center().x - total_w * 0.5;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(
            Pos2::new(x + icon_size * 0.5, rect.center().y),
            Vec2::splat(icon_size),
        );
        paint_vector_icon(ui.painter(), ir, ic, fg, icon_angle);
        x += icon_size + gap;
    }
    ui.painter().galley(
        Pos2::new(x, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    resp
}

fn dropdown_button(ui: &mut egui::Ui, pal: &Palette, label: &str, height: f32) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_medium(12.0), pal.text_primary);
    let w = (10.0 + galley.size().x + 6.0 + 11.0 + 9.0).max(60.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let (fill, border, fg) = button_colors(
        pal,
        BtnTone::Secondary,
        resp.hovered(),
        resp.is_pointer_button_down_on(),
        false,
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(rect.min.x + 10.0, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    let chev_rect = Rect::from_center_size(
        Pos2::new(rect.max.x - 14.0, rect.center().y),
        Vec2::splat(11.0),
    );
    paint_vector_icon(
        ui.painter(),
        chev_rect,
        VectorIcon::ChevronDown,
        pal.text_muted,
        0.0,
    );
    resp
}

fn icon_only_button(
    ui: &mut egui::Ui,
    pal: &Palette,
    tone: BtnTone,
    icon: VectorIcon,
    box_size: f32,
    icon_size: f32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(box_size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let (fill, border, fg) = button_colors(
        pal,
        tone,
        resp.hovered(),
        resp.is_pointer_button_down_on(),
        false,
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let ir = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
    paint_vector_icon(ui.painter(), ir, icon, fg, 0.0);
    resp
}

fn chip_button(ui: &mut egui::Ui, pal: &Palette, label: &str, mono: bool) -> Response {
    let font = if mono {
        font_mono(11.0)
    } else {
        font_medium(11.0)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, pal.text_secondary);
    let w = galley.size().x + 16.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() {
        pal.bg_control_hover
    } else {
        pal.bg_control
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        fill,
        Stroke::new(1.0_f32, pal.border),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        pal.text_secondary,
    );
    resp
}

fn menu_row(
    ui: &mut egui::Ui,
    pal: &Palette,
    label: &str,
    selected: bool,
    danger: bool,
) -> Response {
    let w = ui.available_width().max(150.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if resp.hovered() {
        let hover_bg = if danger {
            pal.blend(pal.bg_surface, pal.err, 0.16)
        } else {
            pal.bg_control_hover
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), hover_bg);
    }

    let fg = if danger {
        pal.err
    } else if selected {
        pal.primary
    } else {
        pal.text_primary
    };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        if selected {
            font_medium(12.5)
        } else {
            font_regular(12.5)
        },
        fg,
    );
    ui.painter().galley(
        Pos2::new(rect.min.x + 10.0, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );

    if selected {
        let check_rect = Rect::from_center_size(
            Pos2::new(rect.max.x - 14.0, rect.center().y),
            Vec2::splat(12.0),
        );
        paint_vector_icon(ui.painter(), check_rect, VectorIcon::Check, pal.primary, 0.0);
    }
    resp
}

fn styled_checkbox(ui: &mut egui::Ui, pal: &Palette, value: &mut bool, label: &str) -> bool {
    let mut changed = false;
    let resp = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (box_rect, _) = ui.allocate_exact_size(Vec2::splat(17.0), Sense::hover());
            let (fill, stroke) = if *value {
                (pal.primary, Stroke::new(1.0_f32, pal.primary))
            } else {
                (pal.bg_inset, Stroke::new(1.0_f32, pal.border_strong))
            };
            ui.painter().rect(
                box_rect,
                CornerRadius::same(4),
                fill,
                stroke,
                StrokeKind::Inside,
            );
            if *value {
                paint_vector_icon(
                    ui.painter(),
                    box_rect.shrink(3.0),
                    VectorIcon::Check,
                    pal.primary_fg,
                    0.0,
                );
            }
            ui.label(
                RichText::new(label)
                    .font(font_regular(12.5))
                    .color(pal.text_primary),
            );
        })
        .response
        .interact(Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    if resp.clicked() {
        *value = !*value;
        changed = true;
    }
    changed
}

fn button_colors(
    pal: &Palette,
    tone: BtnTone,
    hovered: bool,
    active: bool,
    disabled: bool,
) -> (Color32, Color32, Color32) {
    if disabled {
        return (pal.bg_inset, pal.border_subtle, pal.text_muted);
    }
    match tone {
        BtnTone::Primary => {
            let bg = if hovered || active {
                pal.primary_hover
            } else {
                pal.primary
            };
            (bg, bg, pal.primary_fg)
        }
        BtnTone::Warn => {
            let bg = if hovered || active {
                pal.warn_hover
            } else {
                pal.warn
            };
            (bg, bg, pal.warn_fg)
        }
        BtnTone::Accent(accent) => {
            let base_t = if pal.theme.is_dark() { 0.16 } else { 0.12 };
            let hover_t = if pal.theme.is_dark() { 0.28 } else { 0.20 };
            let t = if active || hovered { hover_t } else { base_t };
            let bg = pal.blend(pal.bg_surface, accent, t);
            let border = accent.gamma_multiply(if hovered || active { 0.90 } else { 0.58 });
            let fg = if pal.theme.is_dark() {
                pal.text_primary
            } else {
                pal.blend(accent, pal.text_primary, 0.35)
            };
            (bg, border, fg)
        }
        BtnTone::DangerSubtle => {
            let bg = pal.blend(
                pal.bg_surface,
                pal.err,
                if hovered || active { 0.24 } else { 0.14 },
            );
            let border = pal.blend(pal.border, pal.err, if hovered { 0.65 } else { 0.42 });
            (bg, border, pal.err)
        }
        BtnTone::Secondary => {
            let bg = if active {
                pal.bg_control_active
            } else if hovered {
                pal.bg_control_hover
            } else {
                pal.bg_control
            };
            let border = if hovered { pal.border_strong } else { pal.border };
            (bg, border, pal.text_primary)
        }
        BtnTone::Ghost => {
            let bg = if active {
                pal.bg_control_active
            } else if hovered {
                pal.bg_control
            } else {
                Color32::TRANSPARENT
            };
            let fg = if hovered {
                pal.text_primary
            } else {
                pal.text_secondary
            };
            (bg, Color32::TRANSPARENT, fg)
        }
    }
}

fn paint_progress_bar(
    ui: &mut egui::Ui,
    pal: &Palette,
    width: f32,
    height: f32,
    fraction: Option<f32>,
    color: Color32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let cr = CornerRadius::same((height * 0.5).ceil() as u8);
    ui.painter().rect_filled(rect, cr, pal.bg_inset);
    ui.painter()
        .rect_stroke(rect, cr, Stroke::new(1.0_f32, pal.border_subtle), StrokeKind::Inside);

    match fraction {
        Some(f) => {
            let fill_w =
                (rect.width() * f.clamp(0.0, 1.0)).max(if f > 0.0 { height } else { 0.0 });
            if fill_w > 0.0 {
                let fill_rect =
                    Rect::from_min_size(rect.min, Vec2::new(fill_w.min(rect.width()), rect.height()));
                ui.painter().rect_filled(fill_rect, cr, color);
            }
        }
        None => {
            let t = (ui.ctx().input(|i| i.time) as f32 * 0.85) % 1.0;
            let seg_w = (rect.width() * 0.32).max(24.0);
            let x0 = rect.min.x - seg_w + t * (rect.width() + seg_w);
            let x1 = (x0 + seg_w).min(rect.max.x);
            let x0 = x0.max(rect.min.x);
            if x1 > x0 {
                let seg = Rect::from_min_max(Pos2::new(x0, rect.min.y), Pos2::new(x1, rect.max.y));
                ui.painter().rect_filled(seg, cr, color);
            }
        }
    }
}

fn paint_vector_icon(
    painter: &egui::Painter,
    rect: Rect,
    icon: VectorIcon,
    color: Color32,
    angle: f32,
) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.5;
    let stroke = Stroke::new(1.5_f32, color);

    let rot = |dx: f32, dy: f32| -> Pos2 {
        if angle == 0.0 {
            Pos2::new(c.x + dx, c.y + dy)
        } else {
            let (s, cs) = angle.sin_cos();
            Pos2::new(c.x + dx * cs - dy * s, c.y + dx * s + dy * cs)
        }
    };

    match icon {
        VectorIcon::Sync => {
            let rad = r * 0.78;
            for base in [0.25_f32, PI + 0.25] {
                let mut pts = Vec::with_capacity(11);
                for k in 0..=10 {
                    let a = base + (k as f32 / 10.0) * (PI * 0.72);
                    pts.push(rot(rad * a.cos(), rad * a.sin()));
                }
                painter.add(egui::Shape::line(pts, stroke));
                let tip_a = base + PI * 0.72;
                let tx = rad * tip_a.cos();
                let ty = rad * tip_a.sin();
                let head = r * 0.34;
                let a1 = tip_a - 2.35;
                let a2 = tip_a - 0.85;
                painter.line_segment(
                    [rot(tx, ty), rot(tx + head * a1.cos(), ty + head * a1.sin())],
                    stroke,
                );
                painter.line_segment(
                    [rot(tx, ty), rot(tx + head * a2.cos(), ty + head * a2.sin())],
                    stroke,
                );
            }
        }
        VectorIcon::Settings => {
            painter.circle_stroke(c, r * 0.36, stroke);
            let inner = r * 0.58;
            let outer = r * 0.86;
            for i in 0..8 {
                let a = (i as f32) * (TAU / 8.0);
                painter.line_segment(
                    [
                        Pos2::new(c.x + inner * a.cos(), c.y + inner * a.sin()),
                        Pos2::new(c.x + outer * a.cos(), c.y + outer * a.sin()),
                    ],
                    stroke,
                );
            }
        }
        VectorIcon::Search => {
            let lens_c = Pos2::new(c.x - r * 0.16, c.y - r * 0.16);
            let lens_r = r * 0.56;
            painter.circle_stroke(lens_c, lens_r, stroke);
            let start = Pos2::new(lens_c.x + lens_r * 0.72, lens_c.y + lens_r * 0.72);
            let end = Pos2::new(c.x + r * 0.82, c.y + r * 0.82);
            painter.line_segment([start, end], stroke);
        }
        VectorIcon::Grid => {
            let gap = (r * 0.24).max(1.5);
            let sq = r - gap * 0.5 - 0.5;
            for &(sx, sy) in &[(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let center = Pos2::new(
                    c.x + sx * (gap * 0.5 + sq * 0.5),
                    c.y + sy * (gap * 0.5 + sq * 0.5),
                );
                let cell = Rect::from_center_size(center, Vec2::splat(sq));
                painter.rect_stroke(
                    cell,
                    CornerRadius::same(1),
                    Stroke::new(1.3_f32, color),
                    StrokeKind::Inside,
                );
            }
        }
        VectorIcon::Table => {
            let x0 = c.x - r * 0.8;
            let x1 = c.x + r * 0.8;
            for dy in [-r * 0.56, 0.0, r * 0.56] {
                painter.line_segment([Pos2::new(x0, c.y + dy), Pos2::new(x1, c.y + dy)], stroke);
            }
        }
        VectorIcon::Theme => {
            let rad = r * 0.76;
            painter.circle_stroke(c, rad, stroke);
            let mut pts = Vec::with_capacity(14);
            for k in 0..=12 {
                let a = PI * 0.5 + (k as f32 / 12.0) * PI;
                pts.push(Pos2::new(c.x + rad * a.cos(), c.y + rad * a.sin()));
            }
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        VectorIcon::More => {
            let dr = (r * 0.20).clamp(1.2, 1.8);
            for dx in [-r * 0.58, 0.0, r * 0.58] {
                painter.circle_filled(Pos2::new(c.x + dx, c.y), dr, color);
            }
        }
        VectorIcon::ChevronDown => {
            let w = r * 0.62;
            let h = r * 0.34;
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - w, c.y - h * 0.6),
                    Pos2::new(c.x, c.y + h * 1.1),
                    Pos2::new(c.x + w, c.y - h * 0.6),
                ],
                stroke,
            ));
        }
        VectorIcon::External => {
            let d = r * 0.58;
            let bl = Pos2::new(c.x - d, c.y + d);
            let tr = Pos2::new(c.x + d, c.y - d);
            painter.line_segment([bl, tr], stroke);
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - d * 0.15, tr.y),
                    tr,
                    Pos2::new(tr.x, c.y + d * 0.15),
                ],
                stroke,
            ));
        }
        VectorIcon::Close => {
            let d = r * 0.58;
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                stroke,
            );
        }
        VectorIcon::Check => {
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.68, c.y + r * 0.05),
                    Pos2::new(c.x - r * 0.14, c.y + r * 0.58),
                    Pos2::new(c.x + r * 0.72, c.y - r * 0.52),
                ],
                Stroke::new(1.7_f32, color),
            ));
        }
        VectorIcon::Play => {
            let pts = vec![
                Pos2::new(c.x - r * 0.42, c.y - r * 0.64),
                Pos2::new(c.x + r * 0.68, c.y),
                Pos2::new(c.x - r * 0.42, c.y + r * 0.64),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        VectorIcon::Download => {
            let d = r * 0.62;
            painter.line_segment(
                [Pos2::new(c.x, c.y - d), Pos2::new(c.x, c.y + d * 0.55)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - d * 0.62, c.y + d * 0.02),
                    Pos2::new(c.x, c.y + d * 0.62),
                    Pos2::new(c.x + d * 0.62, c.y + d * 0.02),
                ],
                stroke,
            ));
            painter.line_segment(
                [
                    Pos2::new(c.x - d * 0.8, c.y + d * 0.92),
                    Pos2::new(c.x + d * 0.8, c.y + d * 0.92),
                ],
                stroke,
            );
        }
    }
}

fn table_cell(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    layout: Layout,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    child.shrink_clip_rect(rect);
    add_contents(&mut child);
}

fn table_header_cell(ui: &mut egui::Ui, pal: &Palette, title: &str, width: f32) {
    table_cell(ui, width, 16.0, Layout::left_to_right(Align::Center), |ui| {
        ui.label(
            RichText::new(title)
                .font(font_mono(10.0))
                .strong()
                .color(pal.text_muted),
        );
    });
}

fn modal_frame(pal: &Palette, accent: Color32) -> Frame {
    Frame::new()
        .fill(pal.bg_surface)
        .stroke(Stroke::new(1.0_f32, pal.blend(pal.border_strong, accent, 0.45)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(22))
        .shadow(Shadow {
            offset: [0, 10],
            blur: 30,
            spread: 0,
            color: Color32::from_black_alpha(if pal.theme.is_dark() { 115 } else { 42 }),
        })
}

fn section_heading(ui: &mut egui::Ui, pal: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_semibold(12.0))
            .color(pal.text_secondary),
    );
}

fn draw_divider(ui: &mut egui::Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment(
        [rect.left_center(), rect.right_center()],
        Stroke::new(1.0_f32, pal.border_subtle),
    );
}

fn alert_box(ui: &mut egui::Ui, pal: &Palette, color: Color32, text: &str) {
    Frame::new()
        .fill(pal.blend(pal.bg_surface, color, 0.14))
        .stroke(Stroke::new(1.0_f32, pal.blend(pal.border, color, 0.50)))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).font(font_regular(12.0)).color(color));
        });
}

fn render_markdown_notes(ui: &mut egui::Ui, pal: &Palette, accent: Color32, text: &str) {
    ui.spacing_mut().item_spacing.y = 3.0;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            ui.add_space(4.0);
            continue;
        }

        if let Some(heading) = trimmed
            .strip_prefix("#### ")
            .or_else(|| trimmed.strip_prefix("### "))
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            ui.add_space(4.0);
            ui.label(
                RichText::new(heading.trim())
                    .font(font_semibold(12.0))
                    .color(pal.text_primary),
            );
            continue;
        }

        let leading_spaces = raw_line.chars().take_while(|c| *c == ' ').count();
        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            let indent = (leading_spaces / 2).min(2) as f32 * 12.0;
            ui.horizontal_top(|ui| {
                if indent > 0.0 {
                    ui.add_space(indent);
                }
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new("•")
                        .font(font_semibold(12.0))
                        .color(accent),
                );
                let mut job = egui::text::LayoutJob::default();
                append_inline_markdown(&mut job, item.trim(), pal, accent);
                ui.add(egui::Label::new(job).wrap());
            });
            continue;
        }

        let mut job = egui::text::LayoutJob::default();
        append_inline_markdown(&mut job, trimmed, pal, accent);
        ui.add(egui::Label::new(job).wrap());
    }
}

fn append_inline_markdown(
    job: &mut egui::text::LayoutJob,
    mut input: &str,
    pal: &Palette,
    accent: Color32,
) {
    let regular = egui::TextFormat {
        font_id: font_regular(12.0),
        color: pal.text_secondary,
        ..Default::default()
    };
    let bold = egui::TextFormat {
        font_id: font_semibold(12.0),
        color: pal.text_primary,
        ..Default::default()
    };
    let code = egui::TextFormat {
        font_id: font_mono(11.2),
        color: accent,
        background: pal.bg_surface,
        ..Default::default()
    };

    while !input.is_empty() {
        let next_bold = input.find("**");
        let next_code = input.find('`');
        let next = match (next_bold, next_code) {
            (Some(b), Some(c)) if b < c => Some((b, "**")),
            (Some(_), Some(c)) => Some((c, "`")),
            (Some(b), None) => Some((b, "**")),
            (None, Some(c)) => Some((c, "`")),
            (None, None) => None,
        };
        let Some((pos, delim)) = next else {
            job.append(input, 0.0, regular.clone());
            break;
        };
        if pos > 0 {
            job.append(&input[..pos], 0.0, regular.clone());
        }
        let rest = &input[pos + delim.len()..];
        if let Some(end) = rest.find(delim) {
            let inner = &rest[..end];
            let fmt = if delim == "**" { &bold } else { &code };
            job.append(inner, 0.0, fmt.clone());
            input = &rest[end + delim.len()..];
        } else {
            job.append(delim, 0.0, regular.clone());
            input = rest;
        }
    }
}

fn spec_row_text(
    ui: &mut egui::Ui,
    pal: &Palette,
    key: &str,
    val: &str,
    mono: bool,
    first: &mut bool,
) {
    spec_row_custom(ui, pal, key, first, |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(val)
                    .font(if mono {
                        font_mono(11.5)
                    } else {
                        font_regular(12.0)
                    })
                    .color(pal.text_primary),
            )
            .truncate(),
        )
        .on_hover_text(val);
    });
}

fn spec_row_custom(
    ui: &mut egui::Ui,
    pal: &Palette,
    key: &str,
    first: &mut bool,
    right: impl FnOnce(&mut egui::Ui),
) {
    if !*first {
        ui.add_space(4.0);
        draw_divider(ui, pal);
        ui.add_space(4.0);
    }
    *first = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(key)
                .font(font_medium(12.0))
                .color(pal.text_muted),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

// ---------------------------------------------------------------------------
// Fonts, Theme Visuals, & Helpers
// ---------------------------------------------------------------------------

fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(FONT_MEDIUM)))
}

fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(FONT_SEMIBOLD)))
}

fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

fn load_first_font(paths: &[&str]) -> Option<Vec<u8>> {
    for p in paths {
        if let Ok(bytes) = std::fs::read(p) {
            if bytes.len() > 1024 {
                return Some(bytes);
            }
        }
    }
    None
}

fn configure_fonts(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();

    let base_prop = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let base_mono = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let regular_candidates: &[&str] = &[
        "/usr/share/fonts/TTF/Inter-Regular.ttf",
        "/usr/share/fonts/OTF/Inter-Regular.otf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
    ];
    let medium_candidates: &[&str] = &[
        "/usr/share/fonts/TTF/Inter-Medium.ttf",
        "/usr/share/fonts/OTF/Inter-Medium.otf",
        "/usr/share/fonts/truetype/inter/Inter-Medium.ttf",
        "/usr/share/fonts/noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-M.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "C:\\Windows\\Fonts\\seguisb.ttf",
        "C:\\Windows\\Fonts\\segoeuib.ttf",
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
    ];
    let semibold_candidates: &[&str] = &[
        "/usr/share/fonts/TTF/Inter-SemiBold.ttf",
        "/usr/share/fonts/OTF/Inter-SemiBold.otf",
        "/usr/share/fonts/truetype/inter/Inter-SemiBold.ttf",
        "/usr/share/fonts/noto/NotoSans-SemiBold.ttf",
        "/usr/share/fonts/noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "C:\\Windows\\Fonts\\segoeuib.ttf",
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
    ];
    let mono_candidates: &[&str] = &[
        "/usr/share/fonts/TTF/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "C:\\Windows\\Fonts\\CascadiaMono.ttf",
        "C:\\Windows\\Fonts\\consola.ttf",
        "/System/Library/Fonts/SFNSMono.ttf",
    ];

    let mut regular_stack = base_prop.clone();
    if let Some(bytes) = load_first_font(regular_candidates) {
        defs.font_data.insert(
            "sys_regular".to_string(),
            Arc::new(FontData::from_owned(bytes)),
        );
        regular_stack.insert(0, "sys_regular".to_string());
    }

    let mut medium_stack = regular_stack.clone();
    if let Some(bytes) = load_first_font(medium_candidates) {
        defs.font_data.insert(
            "sys_medium".to_string(),
            Arc::new(FontData::from_owned(bytes)),
        );
        medium_stack.insert(0, "sys_medium".to_string());
    }

    let mut semibold_stack = medium_stack.clone();
    if let Some(bytes) = load_first_font(semibold_candidates) {
        defs.font_data.insert(
            "sys_semibold".to_string(),
            Arc::new(FontData::from_owned(bytes)),
        );
        semibold_stack.insert(0, "sys_semibold".to_string());
    }

    let mut mono_stack = base_mono;
    if let Some(bytes) = load_first_font(mono_candidates) {
        defs.font_data.insert(
            "sys_mono".to_string(),
            Arc::new(FontData::from_owned(bytes)),
        );
        mono_stack.insert(0, "sys_mono".to_string());
    }

    defs.families
        .insert(FontFamily::Proportional, regular_stack);
    defs.families
        .insert(FontFamily::Name(Arc::from(FONT_MEDIUM)), medium_stack);
    defs.families
        .insert(FontFamily::Name(Arc::from(FONT_SEMIBOLD)), semibold_stack);
    defs.families.insert(FontFamily::Monospace, mono_stack);

    ctx.set_fonts(defs);
}

fn apply_visuals(ctx: &egui::Context, pal: &Palette) {
    let mut style = (*ctx.style()).clone();
    let mut vis = if pal.theme.is_dark() {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    vis.panel_fill = pal.bg_canvas;
    vis.window_fill = pal.bg_surface;
    vis.faint_bg_color = pal.bg_inset;
    vis.extreme_bg_color = pal.bg_inset;
    vis.window_stroke = Stroke::new(1.0_f32, pal.border_strong);
    vis.window_corner_radius = CornerRadius::same(8);
    vis.menu_corner_radius = CornerRadius::same(8);
    vis.override_text_color = Some(pal.text_primary);
    vis.hyperlink_color = pal.primary;
    vis.warn_fg_color = pal.warn;
    vis.error_fg_color = pal.err;
    vis.selection.bg_fill = pal.tint(pal.primary, if pal.theme.is_dark() { 80 } else { 55 });
    vis.selection.stroke = Stroke::new(1.0_f32, pal.primary);

    vis.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(if pal.theme.is_dark() { 95 } else { 32 }),
    };
    vis.window_shadow = vis.popup_shadow;

    for wv in [
        &mut vis.widgets.noninteractive,
        &mut vis.widgets.inactive,
        &mut vis.widgets.hovered,
        &mut vis.widgets.active,
        &mut vis.widgets.open,
    ] {
        wv.expansion = 0.0;
        wv.corner_radius = CornerRadius::same(6);
    }
    vis.widgets.noninteractive.bg_fill = pal.bg_surface;
    vis.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    vis.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);

    vis.widgets.inactive.bg_fill = pal.bg_control;
    vis.widgets.inactive.weak_bg_fill = pal.bg_control;
    vis.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    vis.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);

    vis.widgets.hovered.bg_fill = pal.bg_control_hover;
    vis.widgets.hovered.weak_bg_fill = pal.bg_control_hover;
    vis.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.primary);
    vis.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);

    vis.widgets.active.bg_fill = pal.bg_control_active;
    vis.widgets.active.weak_bg_fill = pal.bg_control_active;
    vis.widgets.active.bg_stroke = Stroke::new(1.0_f32, pal.primary);
    vis.widgets.active.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);

    vis.widgets.open.bg_fill = pal.bg_control_hover;
    vis.widgets.open.weak_bg_fill = pal.bg_control_hover;
    vis.widgets.open.bg_stroke = Stroke::new(1.0_f32, pal.primary);
    vis.widgets.open.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);

    style.visuals = vis;
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 6.0,
        handle_min_length: 24.0,
        bar_inner_margin: 3.0,
        bar_outer_margin: 2.0,
        ..egui::style::ScrollStyle::solid()
    };
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.tooltip_width = 360.0;
    ctx.set_style(style);
}

fn load_png_texture(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture(name, color, TextureOptions::LINEAR))
}

fn variant_short_label(v: ChimSimVariant) -> &'static str {
    match v {
        ChimSimVariant::Ai => "AI",
        ChimSimVariant::NoAi => "No AI",
    }
}

fn sort_order_label(order: SortOrder) -> &'static str {
    match order {
        SortOrder::Suite => "Lab index",
        SortOrder::Name => "Name",
        SortOrder::Status => "Status",
        SortOrder::ReleaseDate => "Release date",
    }
}

fn status_rank(status: AppStatus) -> u8 {
    match status {
        AppStatus::UpdateAvailable => 0,
        AppStatus::Downloading | AppStatus::Installing => 1,
        AppStatus::NotInstalled => 2,
        AppStatus::Error => 3,
        AppStatus::UpToDate => 4,
    }
}

fn format_version_summary(
    installed: Option<&DetectedInstall>,
    release: Option<&ReleaseInfo>,
    phase: &AppPhase,
) -> String {
    if let AppPhase::Error(_) = phase {
        return installed.map_or_else(|| "Sync failed".to_string(), |i| format!("v{}", i.version));
    }
    match (installed, release) {
        (Some(i), Some(r)) if compare_versions(&r.version, &i.version) == Ordering::Greater => {
            format!("v{} → v{}", i.version, r.version)
        }
        (Some(i), Some(r)) => {
            let date = format_release_date(&r.published_at);
            if date.is_empty() {
                format!("v{}", i.version)
            } else {
                format!("v{} · {}", i.version, date)
            }
        }
        (Some(i), None) => format!("v{}", i.version),
        (None, Some(r)) => format!("v{} · {}", r.version, format_bytes(r.asset_size)),
        (None, None) if matches!(phase, AppPhase::Checking) => "Querying release...".to_string(),
        (None, None) => "Not installed".to_string(),
    }
}

fn refresh_install_if_stale(
    apps: &mut HashMap<AppId, AppRuntime>,
    state: &mut LauncherState,
    id: AppId,
) -> bool {
    let stale = apps.get(&id).is_none_or(|e| match &e.installed {
        None => true,
        Some(inst) => !is_executable_file(&inst.path),
    });
    if !stale {
        return false;
    }
    let detected = detect_app(id.meta(), state);
    if let Some(entry) = apps.get_mut(&id) {
        entry.installed = detected;
    }
    true
}

fn finish_app_run(
    apps: &mut HashMap<AppId, AppRuntime>,
    banner: &mut Option<Banner>,
    id: AppId,
    expected_banner: &str,
) {
    let still_running = if let Some(entry) = apps.get_mut(&id) {
        entry.running_count = entry.running_count.saturating_sub(1);
        entry.running_count > 0
    } else {
        false
    };
    if !still_running
        && banner
            .as_ref()
            .is_some_and(|b| !b.is_error && b.message == expected_banner)
    {
        *banner = None;
    }
}

fn build_dir_presets() -> Vec<DirPreset> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut presets = vec![DirPreset {
        label: "Default",
        path: default_install_dir(),
    }];
    #[cfg(unix)]
    {
        presets.push(DirPreset {
            label: "~/.local/bin",
            path: home_dir().join(".local").join("bin"),
        });
        presets.push(DirPreset {
            label: "~/bin",
            path: home_dir().join("bin"),
        });
    }
    #[cfg(target_os = "macos")]
    presets.push(DirPreset {
        label: "/usr/local/bin",
        path: PathBuf::from("/usr/local/bin"),
    });
    presets
}

fn grid_column_count(avail: f32, gap: f32) -> usize {
    const MIN_CARD_WIDTH: f32 = 330.0;
    if !avail.is_finite() || avail <= MIN_CARD_WIDTH {
        return 1;
    }
    (((avail + gap) / (MIN_CARD_WIDTH + gap)).floor() as usize).clamp(1, 4)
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
        format!("~/{}", rel.display())
    } else {
        path.display().to_string()
    }
}

fn validate_https_url(url: &str) -> Result<String, String> {
    if url.starts_with("https://")
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        Ok(url.to_string())
    } else {
        Err("Refusing to open non-HTTPS URL".to_string())
    }
}

fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

pub fn run() {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
            std::env::set_var("MALLOC_ARENA_MAX", "2");
        }
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("physim-launcher")
        .with_title("Physim Launcher — Physics Simulator Suite")
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([740.0, 480.0]);

    if let Ok(icon) =
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/physim-launcher.png"))
    {
        viewport = viewport.with_icon(icon);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        "Physim Launcher",
        native_options,
        Box::new(|cc| Ok(Box::new(LauncherApp::new(&cc.egui_ctx)))),
    )
    .expect("failed running Physim Launcher");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_release() -> ReleaseInfo {
        ReleaseInfo {
            tag_name: "v0.10.1".to_string(),
            version: "0.10.1".to_string(),
            title: "v0.10.1".to_string(),
            notes: "- Added new simulator\n- Improved performance".to_string(),
            published_at: "2026-12-12T12:00:00Z".to_string(),
            html_url: "https://github.com/polychroms/physim-laucher/releases/tag/v0.10.1"
                .to_string(),
            asset_name: "Physim_Launcher-0.10.1-x86_64.AppImage".to_string(),
            download_url: String::new(),
            asset_size: 4 * 1024 * 1024,
            expected_sha256: None,
            source_label: "GitHub".to_string(),
        }
    }

    #[test]
    fn grid_columns_scale_cleanly() {
        let gap = 14.0;
        assert_eq!(grid_column_count(0.0, gap), 1);
        assert_eq!(grid_column_count(f32::NAN, gap), 1);
        assert_eq!(grid_column_count(600.0, gap), 1);
        assert_eq!(grid_column_count(680.0, gap), 2);
        assert_eq!(grid_column_count(1050.0, gap), 3);
        assert_eq!(grid_column_count(1380.0, gap), 4);
        assert_eq!(grid_column_count(2400.0, gap), 4);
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
                    downloaded: 50,
                    total: 100
                },
                true,
                false,
                false
            ),
            SyncButtonMode::UpdateAndRestart
        );
        assert_eq!(
            sync_button_mode(
                &SelfUpdatePhase::Downloading {
                    release: rel,
                    downloaded: 50,
                    total: 100
                },
                true,
                true,
                false
            ),
            SyncButtonMode::Updating
        );
        assert_eq!(
            sync_button_mode(
                &SelfUpdatePhase::Ready {
                    version: "0.10.1".to_string(),
                    target: PathBuf::from("/tmp/launcher")
                },
                true,
                false,
                false
            ),
            SyncButtonMode::UpdateAndRestart
        );
    }

    #[test]
    fn validate_https_url_rejects_unsafe_schemes_and_whitespace() {
        assert!(validate_https_url("https://github.com/polychroms/physim-laucher").is_ok());
        assert!(validate_https_url("http://example.com").is_err());
        assert!(validate_https_url("file:///etc/passwd").is_err());
        assert!(validate_https_url("https://example.com & calc").is_err());
    }

    #[test]
    fn finish_app_run_clears_matching_launch_banner_when_last_instance_exits() {
        let mut apps = HashMap::new();
        apps.insert(
            AppId::ChimSim,
            AppRuntime {
                meta: AppId::ChimSim.meta(),
                installed: None,
                release: None,
                changelog: ChangelogState::Idle,
                phase: AppPhase::Idle,
                cancel: None,
                running_count: 2,
                icon: None,
            },
        );
        let mut banner = Some(Banner {
            message: "Launched ChimSim".to_string(),
            is_error: false,
        });

        finish_app_run(&mut apps, &mut banner, AppId::ChimSim, "Launched ChimSim");
        assert_eq!(apps[&AppId::ChimSim].running_count, 1);
        assert!(banner.is_some());

        finish_app_run(&mut apps, &mut banner, AppId::ChimSim, "Launched ChimSim");
        assert_eq!(apps[&AppId::ChimSim].running_count, 0);
        assert!(banner.is_none());

        apps.get_mut(&AppId::ChimSim).unwrap().running_count = 1;
        banner = Some(Banner {
            message: "LightLab is ready".to_string(),
            is_error: false,
        });
        finish_app_run(&mut apps, &mut banner, AppId::ChimSim, "Launched ChimSim");
        assert_eq!(apps[&AppId::ChimSim].running_count, 0);
        assert_eq!(
            banner.as_ref().map(|b| b.message.as_str()),
            Some("LightLab is ready")
        );
    }

    #[test]
    fn variant_mismatch_tracks_installed_chimsim_build_against_selection() {
        let mut runtime = AppRuntime {
            meta: AppId::ChimSim.meta(),
            installed: Some(DetectedInstall {
                version: "0.7.0".to_string(),
                path: PathBuf::from("/tmp/ChimSim-v0.7.0-linux-x86_64-ai.AppImage"),
                kind: InstallKind::AppImage,
                writable: true,
                shadowed_paths: Vec::new(),
                sha256_verified: true,
                variant: Some(ChimSimVariant::Ai),
            }),
            release: None,
            changelog: ChangelogState::Idle,
            phase: AppPhase::Idle,
            cancel: None,
            running_count: 0,
            icon: None,
        };
        assert!(!runtime.has_variant_mismatch(ChimSimVariant::Ai));
        assert!(runtime.has_variant_mismatch(ChimSimVariant::NoAi));

        runtime.installed.as_mut().unwrap().variant = None;
        assert!(!runtime.has_variant_mismatch(ChimSimVariant::NoAi));
    }

    #[test]
    fn refresh_install_if_stale_recovers_moved_executable() {
        let dir = std::env::temp_dir().join(format!("physim_test_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let bin = dir.join(AppId::ChimSim.meta().exe_name());
        std::fs::write(&bin, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let mut state = LauncherState::default();
        state.settings.install_dir = dir.clone();

        let stale_path = dir.join("ChimSim-v0.7.0-linux-x86_64-ai.AppImage");
        let mut apps = HashMap::new();
        apps.insert(
            AppId::ChimSim,
            AppRuntime {
                meta: AppId::ChimSim.meta(),
                installed: Some(DetectedInstall {
                    version: "0.7.0".to_string(),
                    path: stale_path.clone(),
                    kind: InstallKind::AppImage,
                    writable: true,
                    shadowed_paths: Vec::new(),
                    sha256_verified: false,
                    variant: Some(ChimSimVariant::Ai),
                }),
                release: None,
                changelog: ChangelogState::Idle,
                phase: AppPhase::Idle,
                cancel: None,
                running_count: 0,
                icon: None,
            },
        );
        assert!(!is_executable_file(&stale_path));
        assert!(refresh_install_if_stale(&mut apps, &mut state, AppId::ChimSim));
        assert_eq!(
            apps[&AppId::ChimSim].installed.as_ref().map(|i| &i.path),
            Some(&bin)
        );
        assert!(!refresh_install_if_stale(&mut apps, &mut state, AppId::ChimSim));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn headless_egui_renders_all_themes_views_and_modals() {
        let ctx = egui::Context::default();
        let mut app = LauncherApp::new(&ctx);
        app.initial_check_triggered = true;
        app.self_update = SelfUpdatePhase::Available(sample_release());
        if let Some(chim) = app.apps.get_mut(&AppId::ChimSim) {
            chim.release = Some(sample_release());
            chim.changelog = ChangelogState::Loaded(vec![
                ChangelogEntry {
                    tag_name: "v0.7.0".to_string(),
                    version: "0.7.0".to_string(),
                    title: "ChimSim v0.7.0".to_string(),
                    body: "## Highlights\n- **Fast** solver using `checked-rational`\n- Fixed edge case".to_string(),
                    published_at: "2026-12-12T12:00:00Z".to_string(),
                    html_url: "https://github.com/polychroms/ChimSim/releases/tag/v0.7.0".to_string(),
                    prerelease: false,
                },
                ChangelogEntry {
                    tag_name: "v0.6.0-rc1".to_string(),
                    version: "0.6.0-rc1".to_string(),
                    title: "Preview".to_string(),
                    body: "Unmatched **bold and `code".to_string(),
                    published_at: "2026-12-01T12:00:00Z".to_string(),
                    html_url: "https://github.com/polychroms/ChimSim/releases/tag/v0.6.0-rc1".to_string(),
                    prerelease: true,
                },
            ]);
            chim.running_count = 1;
        }

        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0))),
            ..Default::default()
        };

        for theme in [ThemeMode::Obsidian, ThemeMode::Blueprint, ThemeMode::Paper] {
            app.state.settings.theme = theme;
            for view in [ViewMode::Grid, ViewMode::Table] {
                app.state.settings.view = view;
                app.modal = None;
                let _ = ctx.run(input.clone(), |ctx| app.render_frame(ctx));
            }
        }

        app.modal = Some(ActiveModal::Details(AppId::ChimSim));
        let _ = ctx.run(input.clone(), |ctx| app.render_frame(ctx));

        app.modal = Some(ActiveModal::Settings);
        let _ = ctx.run(input, |ctx| app.render_frame(ctx));
    }

    #[test]
    fn card_and_table_pills_stay_clipped_above_bottom_bar() {
        let ctx = egui::Context::default();
        let mut app = LauncherApp::new(&ctx);
        app.initial_check_triggered = true;
        let screen_h = 460.0;
        let bottom_bar_top = screen_h - 32.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, screen_h))),
            ..Default::default()
        };

        for view in [ViewMode::Grid, ViewMode::Table] {
            app.state.settings.view = view;
            let output = ctx.run(input.clone(), |ctx| app.render_frame(ctx));
            let mut seen = 0usize;
            for clipped in output.shapes {
                if let egui::epaint::Shape::Text(ref t) = clipped.shape {
                    let txt = t.galley.text();
                    if txt == "AVAILABLE" || txt == "OPERATIONAL" {
                        seen += 1;
                        assert!(
                            clipped.clip_rect.max.y <= bottom_bar_top + 0.5,
                            "{:?} status pill clip_rect {:?} exceeded bottom bar top {}",
                            view,
                            clipped.clip_rect,
                            bottom_bar_top
                        );
                    }
                }
            }
            assert!(seen > 0, "expected status pill text in {:?} view", view);
        }
    }

    #[test]
    fn details_modal_stays_within_screen_height() {
        let ctx = egui::Context::default();
        let mut app = LauncherApp::new(&ctx);
        app.initial_check_triggered = true;
        if let Some(chim) = app.apps.get_mut(&AppId::ChimSim) {
            chim.installed = Some(DetectedInstall {
                version: "0.7.0".to_string(),
                path: PathBuf::from("/home/user/.local/bin/chimsim"),
                kind: InstallKind::Binary,
                writable: true,
                sha256_verified: false,
                shadowed_paths: vec![PathBuf::from("/home/user/bin/chimsim")],
                variant: Some(ChimSimVariant::Ai),
            });
            chim.release = Some(sample_release());
            chim.changelog = ChangelogState::Loaded(
                (0..10)
                    .map(|i| ChangelogEntry {
                        tag_name: format!("v0.7.{}", i),
                        version: format!("0.7.{}", i),
                        title: format!("Release {}", i),
                        body: "## Highlights\n- Line one\n- Line two\n- Line three".to_string(),
                        published_at: "2026-12-12T12:00:00Z".to_string(),
                        html_url: "https://github.com/polychroms/ChimSim/releases".to_string(),
                        prerelease: false,
                    })
                    .collect(),
            );
        }
        app.modal = Some(ActiveModal::Details(AppId::ChimSim));

        let pal = Palette::for_theme(ResolvedTheme::Obsidian);
        let screen_h = 680.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1080.0, screen_h))),
            ..Default::default()
        };
        let mut output = Default::default();
        for _ in 0..2 {
            output = ctx.run(input.clone(), |ctx| {
                app.render_details_modal(ctx, &pal, AppId::ChimSim);
            });
        }

        let mut saw_header = false;
        let mut saw_footer = false;
        for clipped in output.shapes {
            if let egui::epaint::Shape::Text(ref t) = clipped.shape {
                let txt = t.galley.text();
                if txt == "LAB 08" || txt == "Launch Lab" {
                    let b = clipped.shape.visual_bounding_rect();
                    assert!(
                        b.min.y >= 22.0 && b.max.y <= screen_h - 22.0,
                        "{} rect {:?} too close to/outside screen height {}",
                        txt,
                        b,
                        screen_h
                    );
                    if txt == "LAB 08" {
                        saw_header = true;
                    } else {
                        saw_footer = true;
                    }
                }
            }
        }
        assert!(saw_header && saw_footer, "expected both header and footer visible");
    }

    #[test]
    fn append_inline_markdown_parses_bold_and_code() {
        let pal = Palette::for_theme(ResolvedTheme::Obsidian);
        let mut job = egui::text::LayoutJob::default();
        append_inline_markdown(&mut job, "Added **GPU** via `wgpu` & unmatched **tail", &pal, pal.primary);
        assert_eq!(job.text, "Added GPU via wgpu & unmatched **tail");
        assert!(job.sections.len() >= 5);
    }
}
