use crate::catalog::{
    compare_versions, format_bytes, format_relative_age, format_release_date, AppId, AppMeta,
};
use crate::installer::{
    apply_launcher_cli_update, detect_app, install_release, launch_app_with_exit,
    open_url_or_folder, self_update_writable, uninstall_app, DetectedInstall,
};
use crate::release::{
    download_and_verify, fetch_changelog, fetch_launcher_cli_release,
    fetch_latest_release_with_variant, ChangelogEntry, ReleaseInfo, LAUNCHER_VERSION,
};
use crate::state::{
    home_dir, load_state, now_epoch_secs, save_state, ChimSimVariant, InstallKind, InstallRecord,
    LauncherState, SortOrder, ThemeMode,
};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Gauge, Padding, Paragraph, Row, Scrollbar,
    ScrollbarOrientation, ScrollbarState, Table, TableState, Wrap,
};
use ratatui::{Frame, Terminal};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResolvedTheme {
    Obsidian,
    Blueprint,
    Paper,
}

impl ResolvedTheme {
    fn from_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Obsidian => Self::Obsidian,
            ThemeMode::Blueprint => Self::Blueprint,
            ThemeMode::Paper => Self::Paper,
            ThemeMode::System => {
                // Standard COLORFGBG heuristic ("fg;bg") without adding OS theme crates.
                if let Ok(val) = std::env::var("COLORFGBG") {
                    if let Some(bg) = val.rsplit(';').next().and_then(|s| s.parse::<u8>().ok()) {
                        if matches!(bg, 7 | 15) {
                            return Self::Paper;
                        }
                    }
                }
                Self::Obsidian
            }
        }
    }

    fn is_dark(self) -> bool {
        !matches!(self, Self::Paper)
    }
}

#[derive(Clone, Copy)]
struct Palette {
    theme: ResolvedTheme,
    bg_canvas: Color,
    bg_bar: Color,
    bg_surface: Color,
    bg_row_sel: Color,
    bg_inset: Color,
    border: Color,
    border_strong: Color,
    text_primary: Color,
    text_secondary: Color,
    text_muted: Color,
    primary: Color,
    primary_fg: Color,
    ok: Color,
    warn: Color,
    info: Color,
    busy: Color,
    err: Color,
}

impl Palette {
    fn for_theme(theme: ResolvedTheme) -> Self {
        match theme {
            ResolvedTheme::Obsidian => Self {
                theme,
                bg_canvas: Color::Rgb(9, 12, 18),
                bg_bar: Color::Rgb(13, 17, 26),
                bg_surface: Color::Rgb(18, 24, 36),
                bg_row_sel: Color::Rgb(26, 36, 54),
                bg_inset: Color::Rgb(12, 16, 25),
                border: Color::Rgb(38, 49, 70),
                border_strong: Color::Rgb(56, 74, 106),
                text_primary: Color::Rgb(232, 240, 250),
                text_secondary: Color::Rgb(168, 184, 208),
                text_muted: Color::Rgb(112, 130, 158),
                primary: Color::Rgb(56, 189, 248),
                primary_fg: Color::Rgb(7, 13, 22),
                ok: Color::Rgb(52, 211, 153),
                warn: Color::Rgb(251, 191, 36),
                info: Color::Rgb(56, 189, 248),
                busy: Color::Rgb(167, 139, 250),
                err: Color::Rgb(248, 113, 113),
            },
            ResolvedTheme::Blueprint => Self {
                theme,
                bg_canvas: Color::Rgb(7, 19, 38),
                bg_bar: Color::Rgb(10, 24, 46),
                bg_surface: Color::Rgb(14, 33, 61),
                bg_row_sel: Color::Rgb(22, 50, 88),
                bg_inset: Color::Rgb(9, 22, 42),
                border: Color::Rgb(38, 72, 118),
                border_strong: Color::Rgb(64, 116, 178),
                text_primary: Color::Rgb(224, 242, 254),
                text_secondary: Color::Rgb(165, 204, 240),
                text_muted: Color::Rgb(114, 156, 204),
                primary: Color::Rgb(56, 189, 248),
                primary_fg: Color::Rgb(6, 18, 34),
                ok: Color::Rgb(52, 211, 153),
                warn: Color::Rgb(251, 191, 36),
                info: Color::Rgb(125, 211, 252),
                busy: Color::Rgb(192, 132, 252),
                err: Color::Rgb(251, 113, 133),
            },
            ResolvedTheme::Paper => Self {
                theme,
                bg_canvas: Color::Rgb(243, 246, 251),
                bg_bar: Color::Rgb(235, 240, 248),
                bg_surface: Color::Rgb(255, 255, 255),
                bg_row_sel: Color::Rgb(219, 234, 254),
                bg_inset: Color::Rgb(238, 242, 249),
                border: Color::Rgb(206, 216, 230),
                border_strong: Color::Rgb(148, 173, 206),
                text_primary: Color::Rgb(20, 29, 44),
                text_secondary: Color::Rgb(66, 82, 108),
                text_muted: Color::Rgb(98, 114, 138),
                primary: Color::Rgb(2, 132, 199),
                primary_fg: Color::Rgb(255, 255, 255),
                ok: Color::Rgb(5, 150, 105),
                warn: Color::Rgb(217, 119, 6),
                info: Color::Rgb(2, 132, 199),
                busy: Color::Rgb(124, 58, 237),
                err: Color::Rgb(220, 38, 38),
            },
        }
    }

    fn app_accent(&self, rgb: [u8; 3]) -> Color {
        if self.theme.is_dark() {
            Color::Rgb(rgb[0], rgb[1], rgb[2])
        } else {
            let darken = |v: u8| ((v as f32) * 0.80 + 12.0).round().clamp(0.0, 255.0) as u8;
            Color::Rgb(darken(rgb[0]), darken(rgb[1]), darken(rgb[2]))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FilterTab {
    All,
    Installed,
    Updates,
    Available,
}

impl FilterTab {
    const ALL: [FilterTab; 4] = [
        FilterTab::All,
        FilterTab::Installed,
        FilterTab::Updates,
        FilterTab::Available,
    ];

    fn label(self) -> &'static str {
        match self {
            FilterTab::All => "All",
            FilterTab::Installed => "Installed",
            FilterTab::Updates => "Updates",
            FilterTab::Available => "Available",
        }
    }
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

#[derive(Clone, Debug)]
enum AppPhase {
    Idle,
    Checking,
    Downloading { downloaded: u64, total: u64 },
    Installing,
    Error(String),
}

enum ChangelogState {
    Idle,
    Loading,
    Loaded(Vec<ChangelogEntry>),
    Error(String),
}

#[derive(Clone, Debug)]
enum SelfUpdatePhase {
    Idle,
    Checking,
    Available(ReleaseInfo),
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: u64,
    },
    Updated {
        version: String,
    },
    Error(String),
}

#[derive(Clone, PartialEq, Eq)]
enum ActiveModal {
    Details(AppId),
    Settings,
    ConfirmUninstall(AppId),
    Help,
}

struct Banner {
    text: String,
    is_error: bool,
    created: Instant,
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
        result: Result<InstallRecord, String>,
    },
    AppExited {
        id: AppId,
    },
    SelfCheckFinished(Result<ReleaseInfo, String>),
    SelfDownloadProgress {
        downloaded: u64,
        total: u64,
    },
    SelfUpdateFinished(Result<(String, PathBuf), String>),
}

struct AppRuntime {
    meta: &'static AppMeta,
    installed: Option<DetectedInstall>,
    release: Option<ReleaseInfo>,
    changelog: ChangelogState,
    phase: AppPhase,
    cancel: Option<Arc<AtomicBool>>,
    running_count: usize,
}

impl AppRuntime {
    fn has_update(&self) -> bool {
        match (&self.installed, &self.release) {
            (Some(inst), Some(rel)) => {
                compare_versions(&rel.version, &inst.version) == Ordering::Greater
            }
            _ => false,
        }
    }

    fn has_variant_mismatch(&self, desired: ChimSimVariant) -> bool {
        self.meta.id == AppId::ChimSim
            && self
                .installed
                .as_ref()
                .and_then(|i| i.variant)
                .is_some_and(|v| v != desired)
    }

    fn status(&self) -> AppStatus {
        match self.phase {
            AppPhase::Downloading { .. } => AppStatus::Downloading,
            AppPhase::Installing => AppStatus::Installing,
            AppPhase::Error(_) => AppStatus::Error,
            AppPhase::Idle | AppPhase::Checking => {
                if self.installed.is_none() {
                    AppStatus::NotInstalled
                } else if self.has_update() {
                    AppStatus::UpdateAvailable
                } else {
                    AppStatus::UpToDate
                }
            }
        }
    }
}

struct TuiApp {
    state: LauncherState,
    apps: BTreeMap<AppId, AppRuntime>,
    filter: FilterTab,
    search: String,
    search_active: bool,
    table_state: TableState,
    modal: Option<ActiveModal>,
    detail_scroll: u16,
    detail_max_scroll: u16,
    settings_idx: usize,
    editing_dir: bool,
    install_dir_input: String,
    banner: Option<Banner>,
    self_update: SelfUpdatePhase,
    tick: usize,
    should_quit: bool,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
}

impl TuiApp {
    fn new() -> Self {
        let mut state = load_state();
        let mut apps = BTreeMap::new();
        for id in AppId::ALL {
            let meta = id.meta();
            let installed = detect_app(meta, &mut state);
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
                },
            );
        }
        let install_dir_input = state.settings.install_dir.to_string_lossy().to_string();
        let (tx, rx) = mpsc::channel();
        let mut table_state = TableState::default();
        table_state.select(Some(0));

        Self {
            state,
            apps,
            filter: FilterTab::All,
            search: String::new(),
            search_active: false,
            table_state,
            modal: None,
            detail_scroll: 0,
            detail_max_scroll: 0,
            settings_idx: 0,
            editing_dir: false,
            install_dir_input,
            banner: None,
            self_update: SelfUpdatePhase::Idle,
            tick: 0,
            should_quit: false,
            tx,
            rx,
        }
    }

    fn persist(&self) {
        let _ = save_state(&self.state);
    }

    fn set_banner(&mut self, text: impl Into<String>, is_error: bool) {
        self.banner = Some(Banner {
            text: text.into(),
            is_error,
            created: Instant::now(),
        });
    }

    fn apps_checking(&self) -> bool {
        self.apps
            .values()
            .any(|a| matches!(a.phase, AppPhase::Checking))
    }

    fn any_busy(&self) -> bool {
        matches!(
            self.self_update,
            SelfUpdatePhase::Checking | SelfUpdatePhase::Downloading { .. }
        ) || self.apps.values().any(|a| {
            matches!(
                a.phase,
                AppPhase::Checking | AppPhase::Downloading { .. } | AppPhase::Installing
            ) || matches!(a.changelog, ChangelogState::Loading)
        })
    }

    fn visible_apps(&self) -> Vec<AppId> {
        let q = self.search.trim().to_ascii_lowercase();
        let mut ids: Vec<AppId> = AppId::ALL
            .into_iter()
            .filter(|id| {
                let Some(app) = self.apps.get(id) else {
                    return false;
                };
                let tab_ok = match self.filter {
                    FilterTab::All => true,
                    FilterTab::Installed => app.installed.is_some(),
                    FilterTab::Updates => app.has_update(),
                    FilterTab::Available => app.installed.is_none(),
                };
                if !tab_ok {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                app.meta.full_name.to_ascii_lowercase().contains(&q)
                    || app.meta.slug.to_ascii_lowercase().contains(&q)
                    || app.meta.discipline.to_ascii_lowercase().contains(&q)
                    || app.meta.tagline.to_ascii_lowercase().contains(&q)
                    || app.meta.engine_label.to_ascii_lowercase().contains(&q)
            })
            .collect();

        match self.state.settings.sort {
            SortOrder::Suite => {}
            SortOrder::Name => ids.sort_by_key(|id| id.meta().full_name),
            SortOrder::Status => ids.sort_by_key(|id| {
                let rank = match self.apps.get(id).map(|a| a.status()) {
                    Some(AppStatus::UpdateAvailable) => 0,
                    Some(AppStatus::Downloading | AppStatus::Installing) => 1,
                    Some(AppStatus::Error) => 2,
                    Some(AppStatus::UpToDate) => 3,
                    Some(AppStatus::NotInstalled) | None => 4,
                };
                (rank, id.meta().index_label)
            }),
            SortOrder::ReleaseDate => ids.sort_by(|a, b| {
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
            }),
        }
        ids
    }

    fn selected_id(&self) -> Option<AppId> {
        let visible = self.visible_apps();
        if visible.is_empty() {
            return None;
        }
        let idx = self.table_state.selected().unwrap_or(0).min(visible.len() - 1);
        Some(visible[idx])
    }

    fn clamp_selection(&mut self) {
        let len = self.visible_apps().len();
        if len == 0 {
            self.table_state.select(None);
        } else {
            let next = self.table_state.selected().unwrap_or(0).min(len - 1);
            self.table_state.select(Some(next));
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let visible = self.visible_apps();
        if visible.is_empty() {
            self.table_state.select(None);
            return;
        }
        let cur = self.table_state.selected().unwrap_or(0) as isize;
        let max = (visible.len() - 1) as isize;
        let next = (cur + delta).clamp(0, max) as usize;
        self.table_state.select(Some(next));
        self.detail_scroll = 0;
        if let Some(id) = visible.get(next).copied() {
            self.maybe_fetch_changelog(id, false);
        }
    }

    fn spawn_check_app(&mut self, id: AppId) {
        let Some(entry) = self.apps.get_mut(&id) else {
            return;
        };
        if matches!(
            entry.phase,
            AppPhase::Checking | AppPhase::Downloading { .. } | AppPhase::Installing
        ) {
            return;
        }
        entry.phase = AppPhase::Checking;
        let meta = entry.meta;
        let chimsim_variant = self.state.settings.chimsim_variant;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = fetch_latest_release_with_variant(meta, false, chimsim_variant);
            let _ = tx.send(WorkerEvent::CheckFinished { id, result });
        });
    }

    fn spawn_check_all(&mut self) {
        for id in AppId::ALL {
            self.spawn_check_app(id);
        }
        self.spawn_self_check();
    }

    fn maybe_fetch_changelog(&mut self, id: AppId, force: bool) {
        let Some(entry) = self.apps.get_mut(&id) else {
            return;
        };
        if matches!(entry.changelog, ChangelogState::Loading) {
            return;
        }
        if !force && matches!(entry.changelog, ChangelogState::Loaded(_) | ChangelogState::Error(_))
        {
            return;
        }
        entry.changelog = ChangelogState::Loading;
        let meta = entry.meta;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = fetch_changelog(meta);
            let _ = tx.send(WorkerEvent::ChangelogFinished { id, result });
        });
    }

    fn spawn_install_or_update(&mut self, id: AppId) {
        let Some(entry) = self.apps.get_mut(&id) else {
            return;
        };
        if matches!(
            entry.phase,
            AppPhase::Downloading { .. } | AppPhase::Installing
        ) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        entry.cancel = Some(cancel.clone());
        entry.phase = AppPhase::Downloading {
            downloaded: 0,
            total: entry.release.as_ref().map(|r| r.asset_size).unwrap_or(0),
        };
        let existing = entry.installed.clone();
        let meta = entry.meta;
        let cached_rel = entry.release.clone();
        let settings = self.state.settings.clone();
        let tx = self.tx.clone();

        std::thread::spawn(move || {
            let release = match cached_rel {
                Some(r) => r,
                None => match fetch_latest_release_with_variant(
                    meta,
                    false,
                    settings.chimsim_variant,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::InstallFinished { id, result: Err(e) });
                        return;
                    }
                },
            };
            let tx_prog = tx.clone();
            let bytes = match download_and_verify(&release, &cancel, |downloaded, total| {
                let _ = tx_prog.send(WorkerEvent::DownloadProgress {
                    id,
                    downloaded,
                    total,
                });
            }) {
                Ok(b) => b,
                Err(e) => {
                    let _ = tx.send(WorkerEvent::InstallFinished { id, result: Err(e) });
                    return;
                }
            };
            let _ = tx.send(WorkerEvent::Installing { id });
            let result = install_release(meta, &release, &bytes, existing.as_ref(), &settings);
            let _ = tx.send(WorkerEvent::InstallFinished { id, result });
        });
    }

    fn spawn_self_check(&mut self) {
        if matches!(
            self.self_update,
            SelfUpdatePhase::Checking | SelfUpdatePhase::Downloading { .. }
        ) {
            return;
        }
        self.self_update = SelfUpdatePhase::Checking;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(WorkerEvent::SelfCheckFinished(fetch_launcher_cli_release()));
        });
    }

    fn spawn_self_update(&mut self, rel: ReleaseInfo) {
        if !self_update_writable() {
            self.set_banner("CLI binary path is not user-writable", true);
            return;
        }
        self.self_update = SelfUpdatePhase::Downloading {
            release: rel.clone(),
            downloaded: 0,
            total: rel.asset_size,
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let tx_prog = tx.clone();
            let bytes = match download_and_verify(&rel, &cancel, |downloaded, total| {
                let _ = tx_prog.send(WorkerEvent::SelfDownloadProgress { downloaded, total });
            }) {
                Ok(b) => b,
                Err(e) => {
                    let _ = tx.send(WorkerEvent::SelfUpdateFinished(Err(e)));
                    return;
                }
            };
            let result = apply_launcher_cli_update(&rel, &bytes).map(|p| (rel.version, p));
            let _ = tx.send(WorkerEvent::SelfUpdateFinished(result));
        });
    }

    fn launch_selected(&mut self, id: AppId) {
        let Some(inst) = self.apps.get(&id).and_then(|a| a.installed.clone()) else {
            self.spawn_install_or_update(id);
            return;
        };
        let tx = self.tx.clone();
        match launch_app_with_exit(&inst.path, &[], move || {
            let _ = tx.send(WorkerEvent::AppExited { id });
        }) {
            Ok(()) => {
                if let Some(entry) = self.apps.get_mut(&id) {
                    entry.running_count = entry.running_count.saturating_add(1);
                }
                self.set_banner(format!("Launched {}", id.meta().full_name), false);
            }
            Err(e) => self.set_banner(format!("Launch failed: {}", e), true),
        }
    }

    fn uninstall_confirmed(&mut self, id: AppId) {
        let meta = id.meta();
        let existing = self.apps.get(&id).and_then(|a| a.installed.clone());
        let record = self.state.installed.get(meta.slug).cloned();
        match uninstall_app(meta, existing.as_ref(), record.as_ref()) {
            Ok(()) => {
                self.state.installed.remove(meta.slug);
                if let Some(entry) = self.apps.get_mut(&id) {
                    entry.installed = None;
                    entry.phase = AppPhase::Idle;
                }
                self.persist();
                self.set_banner(format!("Uninstalled {}", meta.full_name), false);
            }
            Err(e) => self.set_banner(format!("Uninstall failed: {}", e), true),
        }
    }

    fn toggle_chimsim_variant(&mut self) {
        let next = match self.state.settings.chimsim_variant {
            ChimSimVariant::Ai => ChimSimVariant::NoAi,
            ChimSimVariant::NoAi => ChimSimVariant::Ai,
        };
        self.state.settings.chimsim_variant = next;
        if let Some(chim) = self.apps.get_mut(&AppId::ChimSim) {
            chim.release = None;
        }
        self.persist();
        self.spawn_check_app(AppId::ChimSim);
        self.set_banner(
            format!("ChimSim build image switched to {}", variant_label(next)),
            false,
        );
    }

    fn cycle_theme(&mut self) {
        let next = match self.state.settings.theme {
            ThemeMode::Obsidian => ThemeMode::Blueprint,
            ThemeMode::Blueprint => ThemeMode::Paper,
            ThemeMode::Paper => ThemeMode::System,
            ThemeMode::System => ThemeMode::Obsidian,
        };
        self.state.settings.theme = next;
        self.persist();
        self.set_banner(format!("Theme: {}", theme_label(next)), false);
    }

    fn cycle_sort(&mut self) {
        let next = match self.state.settings.sort {
            SortOrder::Suite => SortOrder::Name,
            SortOrder::Name => SortOrder::Status,
            SortOrder::Status => SortOrder::ReleaseDate,
            SortOrder::ReleaseDate => SortOrder::Suite,
        };
        self.state.settings.sort = next;
        self.persist();
        self.clamp_selection();
        self.set_banner(format!("Sort: {}", sort_label(next)), false);
    }

    fn rescan_installs(&mut self) {
        for id in AppId::ALL {
            if let Some(entry) = self.apps.get_mut(&id) {
                entry.installed = detect_app(entry.meta, &mut self.state);
            }
        }
        self.persist();
    }

    fn drain_events(&mut self) {
        let mut refetch_changelog = Vec::new();
        let selected_id = self.selected_id();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::CheckFinished { id, result } => {
                    let mut check_ok = false;
                    if let Some(entry) = self.apps.get_mut(&id) {
                        match result {
                            Ok(rel) => {
                                let stale = matches!(
                                    &entry.changelog,
                                    ChangelogState::Loaded(entries)
                                        if !entries.iter().any(|e| e.tag_name == rel.tag_name)
                                );
                                if stale {
                                    entry.changelog = ChangelogState::Idle;
                                    if self.modal == Some(ActiveModal::Details(id))
                                        || selected_id == Some(id)
                                    {
                                        refetch_changelog.push(id);
                                    }
                                }
                                entry.release = Some(rel);
                                entry.phase = AppPhase::Idle;
                                self.state.last_check_epoch = Some(now_epoch_secs());
                                check_ok = true;
                            }
                            Err(e) => entry.phase = AppPhase::Error(e),
                        }
                    }
                    if check_ok {
                        self.persist();
                    }
                }
                WorkerEvent::ChangelogFinished { id, result } => {
                    if let Some(entry) = self.apps.get_mut(&id) {
                        entry.changelog = match result {
                            Ok(entries) => ChangelogState::Loaded(entries),
                            Err(e) => ChangelogState::Error(e),
                        };
                    }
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
                WorkerEvent::InstallFinished { id, result } => {
                    let meta = id.meta();
                    let mut banner_msg = None;
                    let mut should_persist = false;
                    if let Some(entry) = self.apps.get_mut(&id) {
                        entry.cancel = None;
                        match result {
                            Ok(rec) => {
                                self.state.installed.insert(meta.slug.to_string(), rec);
                                entry.installed = detect_app(meta, &mut self.state);
                                entry.phase = AppPhase::Idle;
                                should_persist = true;
                                banner_msg = Some((format!("Installed {}", meta.full_name), false));
                            }
                            Err(e) => {
                                if e == "Download cancelled" {
                                    entry.phase = AppPhase::Idle;
                                    banner_msg = Some((
                                        format!("Cancelled {} download", meta.full_name),
                                        false,
                                    ));
                                } else {
                                    entry.phase = AppPhase::Error(e.clone());
                                    banner_msg =
                                        Some((format!("{} failed: {}", meta.full_name, e), true));
                                }
                            }
                        }
                    }
                    if should_persist {
                        self.persist();
                    }
                    if let Some((text, is_error)) = banner_msg {
                        self.set_banner(text, is_error);
                    }
                }
                WorkerEvent::AppExited { id } => {
                    if let Some(entry) = self.apps.get_mut(&id) {
                        entry.running_count = entry.running_count.saturating_sub(1);
                    }
                }
                WorkerEvent::SelfCheckFinished(result) => match result {
                    Ok(rel) => {
                        if compare_versions(&rel.version, LAUNCHER_VERSION) == Ordering::Greater {
                            self.self_update = SelfUpdatePhase::Available(rel);
                        } else {
                            self.self_update = SelfUpdatePhase::Idle;
                        }
                    }
                    Err(e) => self.self_update = SelfUpdatePhase::Error(e),
                },
                WorkerEvent::SelfDownloadProgress { downloaded, total } => {
                    if let SelfUpdatePhase::Downloading { release, .. } = &self.self_update {
                        self.self_update = SelfUpdatePhase::Downloading {
                            release: release.clone(),
                            downloaded,
                            total,
                        };
                    }
                }
                WorkerEvent::SelfUpdateFinished(result) => match result {
                    Ok((version, path)) => {
                        self.set_banner(
                            format!(
                                "Updated CLI to v{} at {} (restart to run new binary)",
                                version,
                                shorten_home(&path)
                            ),
                            false,
                        );
                        self.self_update = SelfUpdatePhase::Updated { version };
                    }
                    Err(e) => {
                        self.set_banner(format!("CLI update failed: {}", e), true);
                        self.self_update = SelfUpdatePhase::Error(e);
                    }
                },
            }
        }
        for id in refetch_changelog {
            self.maybe_fetch_changelog(id, true);
        }
        if let Some(b) = &self.banner {
            if b.created.elapsed() > Duration::from_secs(7) && !b.is_error {
                self.banner = None;
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }

        if let Some(modal) = self.modal.clone() {
            match modal {
                ActiveModal::Details(id) => self.handle_details_key(key, id),
                ActiveModal::Settings => self.handle_settings_key(key),
                ActiveModal::ConfirmUninstall(id) => match key.code {
                    KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                        self.modal = None;
                        self.uninstall_confirmed(id);
                    }
                    KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') => self.modal = None,
                    _ => {}
                },
                ActiveModal::Help => {
                    if matches!(
                        key.code,
                        KeyCode::Esc | KeyCode::Char('?' | 'q') | KeyCode::Enter
                    ) {
                        self.modal = None;
                    }
                }
            }
            return;
        }

        if self.search_active {
            match key.code {
                KeyCode::Esc => {
                    self.search.clear();
                    self.search_active = false;
                    self.clamp_selection();
                }
                KeyCode::Enter => {
                    self.search_active = false;
                    self.clamp_selection();
                }
                KeyCode::Backspace => {
                    self.search.pop();
                    self.clamp_selection();
                }
                KeyCode::Char(c) => {
                    self.search.push(c);
                    self.clamp_selection();
                }
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Esc => {
                if !self.search.is_empty() {
                    self.search.clear();
                    self.clamp_selection();
                } else if let Some(id) = self.selected_id() {
                    if let Some(flag) = self.apps.get(&id).and_then(|a| a.cancel.as_ref()) {
                        flag.store(true, AtomicOrdering::Relaxed);
                    }
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Home | KeyCode::Char('g') => {
                self.table_state.select(Some(0));
                self.detail_scroll = 0;
                if let Some(id) = self.selected_id() {
                    self.maybe_fetch_changelog(id, false);
                }
            }
            KeyCode::End | KeyCode::Char('G') => {
                let len = self.visible_apps().len();
                if len > 0 {
                    self.table_state.select(Some(len - 1));
                    self.detail_scroll = 0;
                    if let Some(id) = self.selected_id() {
                        self.maybe_fetch_changelog(id, false);
                    }
                }
            }
            KeyCode::Char('1') => {
                self.filter = FilterTab::All;
                self.clamp_selection();
            }
            KeyCode::Char('2') => {
                self.filter = FilterTab::Installed;
                self.clamp_selection();
            }
            KeyCode::Char('3') => {
                self.filter = FilterTab::Updates;
                self.clamp_selection();
            }
            KeyCode::Char('4') => {
                self.filter = FilterTab::Available;
                self.clamp_selection();
            }
            KeyCode::Tab => {
                let idx = FilterTab::ALL
                    .iter()
                    .position(|t| *t == self.filter)
                    .unwrap_or(0);
                self.filter = FilterTab::ALL[(idx + 1) % FilterTab::ALL.len()];
                self.clamp_selection();
            }
            KeyCode::BackTab => {
                let idx = FilterTab::ALL
                    .iter()
                    .position(|t| *t == self.filter)
                    .unwrap_or(0);
                self.filter = FilterTab::ALL[(idx + FilterTab::ALL.len() - 1) % FilterTab::ALL.len()];
                self.clamp_selection();
            }
            KeyCode::Char('/') => self.search_active = true,
            KeyCode::Enter | KeyCode::Char('d') => {
                if let Some(id) = self.selected_id() {
                    self.detail_scroll = 0;
                    self.modal = Some(ActiveModal::Details(id));
                    self.maybe_fetch_changelog(id, false);
                }
            }
            KeyCode::Char('l') => {
                if let Some(id) = self.selected_id() {
                    self.launch_selected(id);
                }
            }
            KeyCode::Char('i' | 'u') => {
                if let Some(id) = self.selected_id() {
                    self.spawn_install_or_update(id);
                }
            }
            KeyCode::Char('c') => {
                if let Some(id) = self.selected_id() {
                    self.spawn_check_app(id);
                }
            }
            KeyCode::Char('s' | 'r') => self.spawn_check_all(),
            KeyCode::Char('x') => {
                if let Some(id) = self.selected_id() {
                    let can_uninstall = self
                        .apps
                        .get(&id)
                        .and_then(|a| a.installed.as_ref())
                        .is_some_and(|i| i.writable);
                    if can_uninstall {
                        self.modal = Some(ActiveModal::ConfirmUninstall(id));
                    } else if let Some(flag) = self.apps.get(&id).and_then(|a| a.cancel.as_ref()) {
                        flag.store(true, AtomicOrdering::Relaxed);
                    }
                }
            }
            KeyCode::Char('v') => self.toggle_chimsim_variant(),
            KeyCode::Char('o') => self.cycle_sort(),
            KeyCode::Char('t') => self.cycle_theme(),
            KeyCode::Char('S') | KeyCode::F(2) => {
                self.install_dir_input = self.state.settings.install_dir.to_string_lossy().to_string();
                self.editing_dir = false;
                self.modal = Some(ActiveModal::Settings);
            }
            KeyCode::Char('U') => {
                if let SelfUpdatePhase::Available(rel) = self.self_update.clone() {
                    self.spawn_self_update(rel);
                } else {
                    self.spawn_self_check();
                }
            }
            KeyCode::Char('?') => self.modal = Some(ActiveModal::Help),
            _ => {}
        }
    }

    fn handle_details_key(&mut self, key: KeyEvent, id: AppId) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'd') => self.modal = None,
            KeyCode::Down | KeyCode::Char('j') => {
                self.detail_scroll = self.detail_scroll.saturating_add(1).min(self.detail_max_scroll);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.detail_scroll = self.detail_scroll.saturating_sub(1);
            }
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.detail_scroll = self
                    .detail_scroll
                    .saturating_add(10)
                    .min(self.detail_max_scroll);
            }
            KeyCode::PageUp => {
                self.detail_scroll = self.detail_scroll.saturating_sub(10);
            }
            KeyCode::Home | KeyCode::Char('g') => self.detail_scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.detail_scroll = self.detail_max_scroll,
            KeyCode::Char('R' | 'r') => self.maybe_fetch_changelog(id, true),
            KeyCode::Char('l') => self.launch_selected(id),
            KeyCode::Char('i' | 'u') => self.spawn_install_or_update(id),
            KeyCode::Char('c') => self.spawn_check_app(id),
            KeyCode::Char('v') if id == AppId::ChimSim => self.toggle_chimsim_variant(),
            KeyCode::Char('f') => {
                if let Some(parent) = self
                    .apps
                    .get(&id)
                    .and_then(|a| a.installed.as_ref())
                    .and_then(|i| i.path.parent())
                    .filter(|p| p.is_dir())
                {
                    open_url_or_folder(&parent.to_string_lossy());
                }
            }
            KeyCode::Char('o') => {
                if let Some(url) = self
                    .apps
                    .get(&id)
                    .and_then(|a| a.release.as_ref())
                    .and_then(|r| validate_https_url(&r.html_url).ok())
                    .or_else(|| {
                        self.apps
                            .get(&id)
                            .and_then(|a| validate_https_url(a.meta.github_url).ok())
                    })
                {
                    open_url_or_folder(&url);
                }
            }
            KeyCode::Char('x') => {
                let can_uninstall = self
                    .apps
                    .get(&id)
                    .and_then(|a| a.installed.as_ref())
                    .is_some_and(|i| i.writable);
                if can_uninstall {
                    self.modal = Some(ActiveModal::ConfirmUninstall(id));
                }
            }
            _ => {}
        }
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        if self.editing_dir {
            match key.code {
                KeyCode::Esc => {
                    self.install_dir_input =
                        self.state.settings.install_dir.to_string_lossy().to_string();
                    self.editing_dir = false;
                }
                KeyCode::Enter => {
                    let trimmed = self.install_dir_input.trim();
                    if !trimmed.is_empty() {
                        self.state.settings.install_dir = PathBuf::from(trimmed);
                        self.rescan_installs();
                        self.set_banner(
                            format!("Install dir: {}", shorten_home(&self.state.settings.install_dir)),
                            false,
                        );
                    }
                    self.editing_dir = false;
                }
                KeyCode::Backspace => {
                    self.install_dir_input.pop();
                }
                KeyCode::Char(c) => self.install_dir_input.push(c),
                _ => {}
            }
            return;
        }

        const ITEMS: usize = 8;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'S') => self.modal = None,
            KeyCode::Up | KeyCode::Char('k') => {
                self.settings_idx = self.settings_idx.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.settings_idx = (self.settings_idx + 1).min(ITEMS - 1);
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => {
                match self.settings_idx {
                    0 => self.cycle_theme(),
                    1 => self.cycle_sort(),
                    2 => self.toggle_chimsim_variant(),
                    3 => {
                        self.state.settings.auto_check_on_start =
                            !self.state.settings.auto_check_on_start;
                        self.persist();
                    }
                    4 => {
                        self.state.settings.auto_update_launcher =
                            !self.state.settings.auto_update_launcher;
                        self.persist();
                    }
                    5 => {
                        self.state.settings.desktop_integration =
                            !self.state.settings.desktop_integration;
                        self.persist();
                    }
                    6 => self.editing_dir = true,
                    7 => {
                        if let SelfUpdatePhase::Available(rel) = self.self_update.clone() {
                            self.spawn_self_update(rel);
                        } else {
                            self.spawn_self_check();
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, frame: &mut Frame) {
        let pal = Palette::for_theme(ResolvedTheme::from_mode(self.state.settings.theme));
        let area = frame.area();
        frame.render_widget(
            Block::default().style(Style::default().bg(pal.bg_canvas).fg(pal.text_primary)),
            area,
        );

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Length(1),
                Constraint::Min(10),
                Constraint::Length(2),
            ])
            .split(area);

        self.render_header(frame, chunks[0], &pal);
        self.render_toolbar(frame, chunks[1], &pal);
        self.render_workspace(frame, chunks[2], &pal);
        self.render_footer(frame, chunks[3], &pal);

        if let Some(modal) = self.modal.clone() {
            match modal {
                ActiveModal::Details(id) => self.render_details_modal(frame, area, &pal, id),
                ActiveModal::Settings => self.render_settings_modal(frame, area, &pal),
                ActiveModal::ConfirmUninstall(id) => {
                    self.render_confirm_uninstall_modal(frame, area, &pal, id)
                }
                ActiveModal::Help => self.render_help_modal(frame, area, &pal),
            }
        }
    }

    fn render_header(&self, frame: &mut Frame, area: Rect, pal: &Palette) {
        let installed = self.apps.values().filter(|a| a.installed.is_some()).count();
        let updates = self.apps.values().filter(|a| a.has_update()).count();
        let running = self.apps.values().filter(|a| a.running_count > 0).count();

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(pal.border_strong))
            .style(Style::default().bg(pal.bg_bar));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let compact = inner.width < 92;
        let has_cli_upd = matches!(self.self_update, SelfUpdatePhase::Available(_));
        let right_w = if compact {
            if has_cli_upd { 36 } else { 26 }
        } else if has_cli_upd {
            54
        } else {
            36
        };
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(24), Constraint::Length(right_w)])
            .split(inner);

        let mut left = vec![
            Span::styled(" ⚛ ", Style::default().fg(pal.primary).add_modifier(Modifier::BOLD)),
            Span::styled(
                "POLY-PHYSIM",
                Style::default()
                    .fg(pal.text_primary)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                if compact { "CLI" } else { "CLI STUDIO" },
                Style::default()
                    .fg(pal.primary_fg)
                    .bg(pal.primary)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                format!("v{}", LAUNCHER_VERSION),
                Style::default().fg(pal.text_muted),
            ),
        ];
        if self.apps_checking() {
            left.push(Span::raw("  "));
            left.push(Span::styled(
                format!("{} SYNC", SPINNER[self.tick % SPINNER.len()]),
                Style::default().fg(pal.busy).add_modifier(Modifier::BOLD),
            ));
        }
        frame.render_widget(Paragraph::new(Line::from(left)), cols[0]);

        let sep = if compact { " · " } else { "  ·  " };
        let mut right = vec![
            Span::styled(
                if compact {
                    format!("● {}/{}", installed, self.apps.len())
                } else {
                    format!("● {}/{} LABS", installed, self.apps.len())
                },
                Style::default().fg(pal.ok).add_modifier(Modifier::BOLD),
            ),
            Span::styled(sep, Style::default().fg(pal.text_muted)),
            Span::styled(
                format!("{} UPD", updates),
                Style::default()
                    .fg(if updates > 0 {
                        pal.warn
                    } else {
                        pal.text_muted
                    })
                    .add_modifier(if updates > 0 {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(sep, Style::default().fg(pal.text_muted)),
            Span::styled(
                format!("{} RUN", running),
                Style::default().fg(if running > 0 {
                    pal.ok
                } else {
                    pal.text_muted
                }),
            ),
        ];
        if let SelfUpdatePhase::Available(rel) = &self.self_update {
            right.push(Span::raw("  "));
            right.push(Span::styled(
                format!(" [U: CLI v{}] ", rel.version),
                Style::default()
                    .fg(pal.primary_fg)
                    .bg(pal.warn)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(right)).alignment(Alignment::Right),
            cols[1],
        );
    }

    fn render_toolbar(&self, frame: &mut Frame, area: Rect, pal: &Palette) {
        let mut spans = vec![Span::raw(" ")];
        for (i, tab) in FilterTab::ALL.into_iter().enumerate() {
            let active = tab == self.filter;
            let count = match tab {
                FilterTab::All => AppId::ALL.len(),
                FilterTab::Installed => self.apps.values().filter(|a| a.installed.is_some()).count(),
                FilterTab::Updates => self.apps.values().filter(|a| a.has_update()).count(),
                FilterTab::Available => self.apps.values().filter(|a| a.installed.is_none()).count(),
            };
            let style = if active {
                Style::default()
                    .fg(pal.primary_fg)
                    .bg(pal.primary)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(pal.text_secondary).bg(pal.bg_surface)
            };
            spans.push(Span::styled(
                format!(" {}:{} ({}) ", i + 1, tab.label(), count),
                style,
            ));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(
            format!("│ Sort:{} ", sort_label(self.state.settings.sort)),
            Style::default().fg(pal.text_muted),
        ));
        spans.push(Span::styled(
            format!(
                "│ ChimSim:{} ",
                variant_label(self.state.settings.chimsim_variant)
            ),
            Style::default().fg(pal.info),
        ));
        if self.search_active {
            spans.push(Span::styled(
                format!("│ /{}_ ", self.search),
                Style::default().fg(pal.warn).add_modifier(Modifier::BOLD),
            ));
        } else if !self.search.is_empty() {
            spans.push(Span::styled(
                format!("│ /{} ", self.search),
                Style::default().fg(pal.primary),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(pal.bg_canvas)),
            area,
        );
    }

    fn render_workspace(&mut self, frame: &mut Frame, area: Rect, pal: &Palette) {
        if area.width >= 100 {
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
                .split(area);
            self.render_app_table(frame, split[0], pal);
            self.render_inspector(frame, split[1], pal);
        } else {
            self.render_app_table(frame, area, pal);
        }
    }

    fn render_app_table(&mut self, frame: &mut Frame, area: Rect, pal: &Palette) {
        let visible = self.visible_apps();
        let header = Row::new(["LAB", "SIMULATOR", "STATUS", "LOCAL", "LATEST"]).style(
            Style::default()
                .fg(pal.text_muted)
                .add_modifier(Modifier::BOLD),
        );

        let rows: Vec<Row> = visible
            .iter()
            .filter_map(|id| self.apps.get(id))
            .map(|app| {
                let accent = pal.app_accent(app.meta.accent_rgb);
                let status_cell = status_span(app, self.tick, pal);
                let local = app
                    .installed
                    .as_ref()
                    .map(|i| format!("v{}", i.version))
                    .unwrap_or_else(|| "—".to_string());
                let latest = app
                    .release
                    .as_ref()
                    .map(|r| format!("v{}", r.version))
                    .unwrap_or_else(|| "—".to_string());
                let title = Line::from(vec![
                    Span::styled(
                        app.meta.title_prefix,
                        Style::default()
                            .fg(pal.text_primary)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        app.meta.title_accent,
                        Style::default().fg(accent).add_modifier(Modifier::BOLD),
                    ),
                ]);
                let latest_color = if app.has_update() {
                    pal.warn
                } else if app.release.is_some() {
                    pal.text_secondary
                } else {
                    pal.text_muted
                };
                Row::new(vec![
                    Line::from(Span::styled(
                        app.meta.index_label,
                        Style::default().fg(accent).add_modifier(Modifier::BOLD),
                    )),
                    title,
                    Line::from(status_cell),
                    Line::from(Span::styled(
                        local,
                        Style::default().fg(if app.installed.is_some() {
                            pal.text_primary
                        } else {
                            pal.text_muted
                        }),
                    )),
                    Line::from(Span::styled(latest, Style::default().fg(latest_color))),
                ])
                .height(2)
            })
            .collect();

        let table_block = Block::default()
            .title(Span::styled(
                format!(" LAB REGISTRY ({}) ", visible.len()),
                Style::default()
                    .fg(pal.text_secondary)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(pal.border))
            .style(Style::default().bg(pal.bg_surface))
            .padding(Padding::horizontal(1));

        if visible.is_empty() {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "No labs match the current filter. Press Esc to clear search.",
                    Style::default().fg(pal.text_muted),
                )))
                .alignment(Alignment::Center)
                .block(table_block),
                area,
            );
            return;
        }

        let table = Table::new(
            rows,
            [
                Constraint::Length(4),
                Constraint::Min(20),
                Constraint::Length(14),
                Constraint::Length(9),
                Constraint::Length(9),
            ],
        )
        .header(header)
        .block(table_block)
        .row_highlight_style(
            Style::default()
                .bg(pal.bg_row_sel)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

        frame.render_stateful_widget(table, area, &mut self.table_state);
    }

    fn render_inspector(&self, frame: &mut Frame, area: Rect, pal: &Palette) {
        let Some(id) = self.selected_id() else {
            frame.render_widget(
                Block::default()
                    .title(" INSPECTOR ")
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(pal.border))
                    .style(Style::default().bg(pal.bg_surface)),
                area,
            );
            return;
        };
        let Some(app) = self.apps.get(&id) else {
            return;
        };
        let accent = pal.app_accent(app.meta.accent_rgb);

        let block = Block::default()
            .title(Line::from(vec![
                Span::styled(
                    format!(" LAB {} ", app.meta.index_label),
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("· {} ", app.meta.discipline),
                    Style::default().fg(pal.text_muted),
                ),
            ]))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(pal.bg_surface))
            .padding(Padding::new(1, 1, 0, 0));

        let inner = block.inner(area);
        frame.render_widget(block, area);

        let dl_h = match app.phase {
            AppPhase::Downloading { .. } | AppPhase::Installing => 2,
            _ => 0,
        };
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(11),
                Constraint::Length(dl_h),
                Constraint::Min(3),
            ])
            .split(inner);

        let mut header_lines = vec![
            Line::from(vec![
                Span::styled(
                    app.meta.title_prefix,
                    Style::default()
                        .fg(pal.text_primary)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    app.meta.title_accent,
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                status_span(app, self.tick, pal),
            ]),
            Line::from(Span::styled(
                app.meta.subtitle,
                Style::default().fg(pal.text_secondary),
            )),
            Line::from(""),
            spec_line(
                "Installed",
                &app.installed
                    .as_ref()
                    .map(|i| {
                        format!(
                            "v{} ({})",
                            i.version,
                            match i.kind {
                                InstallKind::Binary => "Binary",
                                InstallKind::AppImage => "AppImage",
                            }
                        )
                    })
                    .unwrap_or_else(|| "Not installed".to_string()),
                pal,
                pal.text_primary,
            ),
            spec_line(
                "Latest",
                &app.release
                    .as_ref()
                    .map(|r| {
                        let d = format_release_date(&r.published_at);
                        if d.is_empty() {
                            format!("{} ({})", r.tag_name, format_bytes(r.asset_size))
                        } else {
                            format!("{} · {} · {}", r.tag_name, format_bytes(r.asset_size), d)
                        }
                    })
                    .unwrap_or_else(|| "Not checked yet".to_string()),
                pal,
                if app.has_update() {
                    pal.warn
                } else {
                    pal.text_secondary
                },
            ),
            spec_line("Engine", app.meta.engine_label, pal, pal.text_secondary),
        ];

        if id == AppId::ChimSim {
            let inst_v = app
                .installed
                .as_ref()
                .and_then(|i| i.variant)
                .map(variant_label)
                .unwrap_or("—");
            header_lines.push(spec_line(
                "Build Image",
                &format!(
                    "{} (installed: {})  [v: switch]",
                    variant_label(self.state.settings.chimsim_variant),
                    inst_v
                ),
                pal,
                if app.has_variant_mismatch(self.state.settings.chimsim_variant) {
                    pal.warn
                } else {
                    pal.info
                },
            ));
        } else if let Some(inst) = &app.installed {
            header_lines.push(spec_line(
                "Location",
                &shorten_home(&inst.path),
                pal,
                pal.text_muted,
            ));
        }

        header_lines.push(Line::from(""));
        header_lines.push(Line::from(Span::styled(
            "CHANGELOG  (Enter: full view · r: refresh)",
            Style::default()
                .fg(pal.text_primary)
                .add_modifier(Modifier::BOLD),
        )));
        frame.render_widget(
            Paragraph::new(header_lines).wrap(Wrap { trim: true }),
            parts[0],
        );

        if dl_h > 0 {
            render_progress_gauge(frame, parts[1], app, self.tick, pal, accent);
        }

        let log_lines = build_changelog_lines(app, pal, accent, 3);
        let log_box = Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(pal.border))
            .style(Style::default().bg(pal.bg_inset));
        frame.render_widget(
            Paragraph::new(log_lines)
                .block(log_box)
                .wrap(Wrap { trim: false }),
            parts[2],
        );
    }

    fn render_footer(&self, frame: &mut Frame, area: Rect, pal: &Palette) {
        let installed = self.apps.values().filter(|a| a.installed.is_some()).count();
        let telemetry = if let Some(b) = &self.banner {
            Line::from(vec![
                Span::styled(
                    if b.is_error { " ● " } else { " ● " },
                    Style::default().fg(if b.is_error { pal.err } else { pal.ok }),
                ),
                Span::styled(
                    b.text.as_str(),
                    Style::default().fg(if b.is_error { pal.err } else { pal.text_primary }),
                ),
            ])
        } else {
            let sync = if self.apps_checking() {
                format!("{} SYNCING RELEASES...", SPINNER[self.tick % SPINNER.len()])
            } else if let Some(ts) = self.state.last_check_epoch {
                format!(
                    "SYNCED {} · {}/{} LABS INSTALLED",
                    format_relative_age(now_epoch_secs(), ts),
                    installed,
                    self.apps.len()
                )
            } else {
                format!(
                    "LOCAL SCAN · {}/{} LABS INSTALLED",
                    installed,
                    self.apps.len()
                )
            };
            let host = format!(
                "HOST: {} {} · {}",
                std::env::consts::OS.to_ascii_uppercase(),
                std::env::consts::ARCH.to_ascii_uppercase(),
                shorten_home(&self.state.settings.install_dir)
            );
            Line::from(vec![
                Span::styled(" ● ", Style::default().fg(pal.ok)),
                Span::styled(format!("TELEMETRY: {}   ", sync), Style::default().fg(pal.text_muted)),
                Span::styled(host, Style::default().fg(pal.text_muted)),
            ])
        };

        let keys = if area.width >= 120 {
            vec![
                key_span("↑↓/jk", "Select", pal),
                key_span("Enter", "Details", pal),
                key_span("l", "Launch", pal),
                key_span("i", "Install/Upd", pal),
                key_span("s", "Sync", pal),
                key_span("v", "ChimSim", pal),
                key_span("/", "Search", pal),
                key_span("t", "Theme", pal),
                key_span("S", "Settings", pal),
                key_span("?", "Help", pal),
                key_span("q", "Quit", pal),
            ]
        } else {
            vec![
                key_span("↑↓", "Sel", pal),
                key_span("⏎", "Info", pal),
                key_span("l", "Run", pal),
                key_span("i", "Inst", pal),
                key_span("s", "Sync", pal),
                key_span("/", "Find", pal),
                key_span("?", "Help", pal),
                key_span("q", "Quit", pal),
            ]
        }
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();

        frame.render_widget(
            Paragraph::new(vec![telemetry, Line::from(keys)]).style(Style::default().bg(pal.bg_bar)),
            area,
        );
    }

    fn render_details_modal(&mut self, frame: &mut Frame, area: Rect, pal: &Palette, id: AppId) {
        let Some(app) = self.apps.get(&id) else {
            self.modal = None;
            return;
        };
        let accent = pal.app_accent(app.meta.accent_rgb);
        let modal_w = area.width.saturating_sub(4).clamp(40, 96);
        let modal_h = area.height.saturating_sub(2).clamp(14, 40);
        let popup = centered_rect(modal_w, modal_h, area);
        frame.render_widget(Clear, popup);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(pal.bg_surface));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(5),
                Constraint::Length(2),
            ])
            .split(inner);

        // Pinned header
        let header = vec![
            Line::from(vec![
                Span::styled(
                    format!(" LAB {} ", app.meta.index_label),
                    Style::default()
                        .fg(pal.primary_fg)
                        .bg(accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    app.meta.title_prefix,
                    Style::default()
                        .fg(pal.text_primary)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    app.meta.title_accent,
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                status_span(app, self.tick, pal),
            ]),
            Line::from(Span::styled(
                format!(" {}", app.meta.subtitle),
                Style::default().fg(pal.text_secondary),
            )),
            Line::from(Span::styled(
                "─".repeat(layout[0].width as usize),
                Style::default().fg(pal.border),
            )),
        ];
        frame.render_widget(Paragraph::new(header), layout[0]);

        // Scrollable body
        let mut lines = Vec::new();
        lines.push(Line::from(Span::styled(
            app.meta.description,
            Style::default().fg(pal.text_secondary),
        )));
        lines.push(Line::from(""));

        if let AppPhase::Error(err) = &app.phase {
            lines.push(Line::from(vec![
                Span::styled(
                    " ⚠ ERROR: ",
                    Style::default().fg(pal.err).add_modifier(Modifier::BOLD),
                ),
                Span::styled(err.as_str(), Style::default().fg(pal.err)),
            ]));
            lines.push(Line::from(""));
        }
        if let Some(inst) = &app.installed {
            if !inst.shadowed_paths.is_empty() {
                let joined = inst
                    .shadowed_paths
                    .iter()
                    .map(|p| shorten_home(p))
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(Line::from(vec![
                    Span::styled(
                        " ⚠ SHADOWED ON PATH: ",
                        Style::default().fg(pal.warn).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(joined, Style::default().fg(pal.warn)),
                ]));
                lines.push(Line::from(""));
            }
        }

        lines.push(spec_line(
            "Installed",
            &app.installed
                .as_ref()
                .map(|i| {
                    format!(
                        "v{} ({})",
                        i.version,
                        match i.kind {
                            InstallKind::Binary => "Binary",
                            InstallKind::AppImage => "AppImage",
                        }
                    )
                })
                .unwrap_or_else(|| "Not installed".to_string()),
            pal,
            pal.text_primary,
        ));
        if let Some(inst) = &app.installed {
            lines.push(spec_line(
                "Location",
                &shorten_home(&inst.path),
                pal,
                pal.text_secondary,
            ));
            lines.push(spec_line(
                "Integrity",
                if inst.sha256_verified {
                    "SHA-256 verified"
                } else {
                    "Detected locally"
                },
                pal,
                pal.text_secondary,
            ));
        }
        lines.push(spec_line(
            "Latest",
            &app.release
                .as_ref()
                .map(|r| format!("{} ({})", r.tag_name, format_bytes(r.asset_size)))
                .unwrap_or_else(|| "Not checked yet".to_string()),
            pal,
            if app.has_update() {
                pal.warn
            } else {
                pal.text_secondary
            },
        ));
        if let Some(r) = &app.release {
            let d = format_release_date(&r.published_at);
            if !d.is_empty() {
                lines.push(spec_line("Released", &d, pal, pal.text_muted));
            }
        }
        lines.push(spec_line("Engine", app.meta.engine_label, pal, pal.text_secondary));
        if id == AppId::ChimSim {
            let inst_v = app
                .installed
                .as_ref()
                .and_then(|i| i.variant)
                .map(variant_label)
                .unwrap_or("—");
            lines.push(spec_line(
                "Build Image",
                &format!(
                    "{} (installed: {})",
                    variant_label(self.state.settings.chimsim_variant),
                    inst_v
                ),
                pal,
                pal.info,
            ));
        }

        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled(
                "CHANGELOG ",
                Style::default()
                    .fg(pal.text_primary)
                    .add_modifier(Modifier::BOLD),
            ),
            match &app.changelog {
                ChangelogState::Loading => Span::styled(
                    format!("{} Loading releases...", SPINNER[self.tick % SPINNER.len()]),
                    Style::default().fg(pal.busy),
                ),
                ChangelogState::Loaded(entries) => Span::styled(
                    format!(
                        "({} {})",
                        entries.len(),
                        if entries.len() == 1 {
                            "release"
                        } else {
                            "releases"
                        }
                    ),
                    Style::default().fg(pal.text_muted),
                ),
                _ => Span::raw(""),
            },
        ]));
        lines.push(Line::from(Span::styled(
            "─".repeat(layout[1].width.saturating_sub(2) as usize),
            Style::default().fg(pal.border),
        )));
        lines.extend(build_changelog_lines(app, pal, accent, 20));

        let body_area = layout[1].inner(Margin {
            horizontal: 1,
            vertical: 0,
        });
        let content_w = body_area.width.saturating_sub(1).max(1);
        let para = Paragraph::new(lines.clone()).wrap(Wrap { trim: false });
        let total_lines = estimate_wrapped_lines(&lines, content_w);
        self.detail_max_scroll = total_lines.saturating_sub(body_area.height as usize) as u16;
        self.detail_scroll = self.detail_scroll.min(self.detail_max_scroll);

        frame.render_widget(para.scroll((self.detail_scroll, 0)), body_area);
        if self.detail_max_scroll > 0 {
            let mut sb_state = ScrollbarState::new(self.detail_max_scroll as usize + 1)
                .position(self.detail_scroll as usize);
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .thumb_style(Style::default().fg(accent))
                    .track_style(Style::default().fg(pal.border)),
                layout[1],
                &mut sb_state,
            );
        }

        // Pinned footer
        let mut foot_keys = vec![
            key_span("j/k", "Scroll", pal),
            key_span("l", "Launch", pal),
            key_span("i", if app.has_update() { "Update" } else { "Install" }, pal),
            key_span("r", "Refresh", pal),
            key_span("o", "GitHub", pal),
        ];
        if app.installed.is_some() {
            foot_keys.push(key_span("f", "Folder", pal));
        }
        if app.installed.as_ref().is_some_and(|i| i.writable) {
            foot_keys.push(key_span("x", "Uninstall", pal));
        }
        foot_keys.push(key_span("Esc", "Close", pal));
        let foot = vec![
            Line::from(Span::styled(
                "─".repeat(layout[2].width as usize),
                Style::default().fg(pal.border),
            )),
            Line::from(foot_keys.into_iter().flatten().collect::<Vec<_>>()),
        ];
        frame.render_widget(Paragraph::new(foot), layout[2]);
    }

    fn render_settings_modal(&self, frame: &mut Frame, area: Rect, pal: &Palette) {
        let popup = centered_rect(area.width.saturating_sub(6).clamp(48, 72), 16, area);
        frame.render_widget(Clear, popup);
        let block = Block::default()
            .title(Span::styled(
                " Observatory Settings ",
                Style::default()
                    .fg(pal.text_primary)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(pal.primary))
            .style(Style::default().bg(pal.bg_surface))
            .padding(Padding::new(2, 2, 1, 1));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);

        let self_status = match &self.self_update {
            SelfUpdatePhase::Idle => format!("Up to date (v{}) — Enter to check", LAUNCHER_VERSION),
            SelfUpdatePhase::Checking => "Checking GitHub Releases...".to_string(),
            SelfUpdatePhase::Available(r) => format!("Update available: v{} — Enter to install", r.version),
            SelfUpdatePhase::Downloading { downloaded, total, .. } => {
                format!("Downloading {} / {}", format_bytes(*downloaded), format_bytes(*total))
            }
            SelfUpdatePhase::Updated { version, .. } => format!("Updated to v{} (restart CLI)", version),
            SelfUpdatePhase::Error(e) => format!("Error: {}", e),
        };
        let dir_display = if self.editing_dir {
            format!("{}_", self.install_dir_input)
        } else {
            shorten_home(&self.state.settings.install_dir)
        };
        let rows = [
            ("Theme", theme_label(self.state.settings.theme).to_string()),
            ("Sort Order", sort_label(self.state.settings.sort).to_string()),
            (
                "ChimSim Build",
                variant_label(self.state.settings.chimsim_variant).to_string(),
            ),
            (
                "Auto-check on start",
                on_off(self.state.settings.auto_check_on_start).to_string(),
            ),
            (
                "Auto-update launcher",
                on_off(self.state.settings.auto_update_launcher).to_string(),
            ),
            (
                "Desktop integration",
                on_off(self.state.settings.desktop_integration).to_string(),
            ),
            ("Install directory", dir_display),
            ("CLI Self-Update", self_status),
        ];

        let mut lines = Vec::new();
        for (idx, (label, value)) in rows.iter().enumerate() {
            let sel = idx == self.settings_idx;
            let row_style = if sel {
                Style::default()
                    .bg(pal.bg_row_sel)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{} {:<22}", if sel { "▸" } else { " " }, label),
                    row_style.fg(if sel { pal.primary } else { pal.text_secondary }),
                ),
                Span::styled(
                    value.as_str(),
                    row_style.fg(if sel && self.editing_dir && idx == 6 {
                        pal.warn
                    } else {
                        pal.text_primary
                    }),
                ),
            ]));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled(
                if self.editing_dir {
                    "Enter: Save directory  ·  Esc: Cancel edit"
                } else {
                    "↑↓: Move  ·  Enter/←/→: Change  ·  Esc: Close"
                },
                Style::default().fg(pal.text_muted),
            ),
        ]));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }

    fn render_confirm_uninstall_modal(
        &self,
        frame: &mut Frame,
        area: Rect,
        pal: &Palette,
        id: AppId,
    ) {
        let popup = centered_rect(area.width.saturating_sub(6).clamp(40, 56), 7, area);
        frame.render_widget(Clear, popup);
        let block = Block::default()
            .title(Span::styled(
                " Confirm Uninstall ",
                Style::default().fg(pal.err).add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(pal.err))
            .style(Style::default().bg(pal.bg_surface))
            .padding(Padding::new(2, 2, 1, 1));
        let path = self
            .apps
            .get(&id)
            .and_then(|a| a.installed.as_ref())
            .map(|i| shorten_home(&i.path))
            .unwrap_or_default();
        let text = vec![
            Line::from(Span::styled(
                format!("Remove {}?", id.meta().full_name),
                Style::default()
                    .fg(pal.text_primary)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(path, Style::default().fg(pal.text_muted))),
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    "[y/Enter] Uninstall",
                    Style::default().fg(pal.err).add_modifier(Modifier::BOLD),
                ),
                Span::raw("    "),
                Span::styled("[n/Esc] Cancel", Style::default().fg(pal.text_secondary)),
            ]),
        ];
        frame.render_widget(Paragraph::new(text).block(block), popup);
    }

    fn render_help_modal(&self, frame: &mut Frame, area: Rect, pal: &Palette) {
        let popup = centered_rect(area.width.saturating_sub(6).clamp(46, 66), 19, area);
        frame.render_widget(Clear, popup);
        let block = Block::default()
            .title(Span::styled(
                " Keyboard Shortcuts ",
                Style::default()
                    .fg(pal.primary)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(pal.primary))
            .style(Style::default().bg(pal.bg_surface))
            .padding(Padding::new(2, 2, 1, 1));
        let entries = [
            ("↑ / ↓ / j / k", "Select lab or scroll changelog"),
            ("g / G / Home / End", "Jump to top / bottom"),
            ("Enter / d", "Open detailed app view & changelog"),
            ("l", "Launch selected lab"),
            ("i / u", "Install or update selected lab"),
            ("c / s", "Check selected / sync all labs + CLI"),
            ("x", "Uninstall selected lab (or cancel download)"),
            ("v", "Toggle ChimSim AI / No-AI build"),
            ("1-4 / Tab", "Switch filter tab"),
            ("/", "Search by name, discipline, or engine"),
            ("o / t", "Cycle sort order / color theme"),
            ("S / F2", "Open settings (install dir, toggles)"),
            ("U", "Check / install CLI self-update"),
            ("? / q", "Help / Quit"),
        ];
        let mut lines: Vec<Line> = entries
            .into_iter()
            .map(|(k, desc)| {
                Line::from(vec![
                    Span::styled(
                        format!("{:<20}", k),
                        Style::default().fg(pal.primary).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(desc, Style::default().fg(pal.text_secondary)),
                ])
            })
            .collect();
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Press Esc or ? to close",
            Style::default().fg(pal.text_muted),
        )));
        frame.render_widget(Paragraph::new(lines).block(block), popup);
    }
}

fn render_progress_gauge(
    frame: &mut Frame,
    area: Rect,
    app: &AppRuntime,
    tick: usize,
    pal: &Palette,
    accent: Color,
) {
    let (ratio, label, color) = match app.phase {
        AppPhase::Downloading { downloaded, total } => {
            let r = if total > 0 {
                (downloaded as f64 / total as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let lbl = if total > 0 {
                format!(
                    "Downloading {} / {} ({:.0}%)  [Esc: cancel]",
                    format_bytes(downloaded),
                    format_bytes(total),
                    r * 100.0
                )
            } else {
                format!("Downloading {}...  [Esc: cancel]", format_bytes(downloaded))
            };
            (r, lbl, accent)
        }
        AppPhase::Installing => (
            1.0,
            format!("{} Deploying binary...", SPINNER[tick % SPINNER.len()]),
            pal.busy,
        ),
        _ => return,
    };
    let gauge = Gauge::default()
        .ratio(ratio)
        .label(label)
        .gauge_style(Style::default().fg(color).bg(pal.bg_inset));
    frame.render_widget(gauge, area);
}

fn build_changelog_lines(
    app: &AppRuntime,
    pal: &Palette,
    accent: Color,
    max_entries: usize,
) -> Vec<Line<'static>> {
    match &app.changelog {
        ChangelogState::Loaded(entries) if !entries.is_empty() => {
            let latest_tag = app
                .release
                .as_ref()
                .map(|r| r.tag_name.as_str())
                .or_else(|| {
                    entries
                        .iter()
                        .find(|e| !e.prerelease)
                        .map(|e| e.tag_name.as_str())
                });
            let mut out = Vec::new();
            for (idx, entry) in entries.iter().take(max_entries).enumerate() {
                if idx > 0 {
                    out.push(Line::from(""));
                }
                let is_latest = latest_tag == Some(entry.tag_name.as_str());
                let is_installed = app
                    .installed
                    .as_ref()
                    .is_some_and(|i| i.version == entry.version);
                let mut head = vec![Span::styled(
                    entry.tag_name.clone(),
                    Style::default()
                        .fg(if is_latest { accent } else { pal.text_primary })
                        .add_modifier(Modifier::BOLD),
                )];
                if entry.title != entry.tag_name
                    && entry.title != format!("{} {}", app.meta.full_name, entry.tag_name)
                {
                    head.push(Span::styled(
                        format!(" {}", entry.title),
                        Style::default().fg(pal.text_secondary),
                    ));
                }
                if is_latest {
                    head.push(Span::raw(" "));
                    head.push(Span::styled(
                        " LATEST ",
                        Style::default()
                            .fg(pal.primary_fg)
                            .bg(accent)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                if is_installed {
                    head.push(Span::raw(" "));
                    head.push(Span::styled(
                        " INSTALLED ",
                        Style::default()
                            .fg(pal.primary_fg)
                            .bg(pal.ok)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                if entry.prerelease {
                    head.push(Span::raw(" "));
                    head.push(Span::styled(
                        " PRE ",
                        Style::default()
                            .fg(pal.primary_fg)
                            .bg(pal.warn)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                let date = format_release_date(&entry.published_at);
                if !date.is_empty() {
                    head.push(Span::styled(
                        format!("  {}", date),
                        Style::default().fg(pal.text_muted),
                    ));
                }
                out.push(Line::from(head));
                if entry.body.trim().is_empty() {
                    out.push(Line::from(Span::styled(
                        "No release notes provided.",
                        Style::default().fg(pal.text_muted),
                    )));
                } else {
                    out.extend(render_markdown_lines(&entry.body, pal, accent));
                }
            }
            out
        }
        ChangelogState::Error(err) => {
            let mut out = vec![Line::from(Span::styled(
                format!("Full changelog unavailable: {}", err),
                Style::default().fg(pal.warn),
            ))];
            if let Some(rel) = app.release.as_ref().filter(|r| !r.notes.trim().is_empty()) {
                out.push(Line::from(""));
                out.push(Line::from(Span::styled(
                    rel.tag_name.clone(),
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                )));
                out.extend(render_markdown_lines(rel.notes.trim(), pal, accent));
            }
            out
        }
        ChangelogState::Loading => {
            let mut out = vec![Line::from(Span::styled(
                "Fetching release history from GitHub...",
                Style::default().fg(pal.busy),
            ))];
            if let Some(rel) = app.release.as_ref().filter(|r| !r.notes.trim().is_empty()) {
                out.push(Line::from(""));
                out.extend(render_markdown_lines(rel.notes.trim(), pal, accent));
            }
            out
        }
        _ => {
            if let Some(rel) = app.release.as_ref().filter(|r| !r.notes.trim().is_empty()) {
                let mut out = vec![Line::from(Span::styled(
                    rel.tag_name.clone(),
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ))];
                out.extend(render_markdown_lines(rel.notes.trim(), pal, accent));
                out
            } else {
                vec![Line::from(Span::styled(
                    "No changelog entries loaded yet.",
                    Style::default().fg(pal.text_muted),
                ))]
            }
        }
    }
}

fn render_markdown_lines(text: &str, pal: &Palette, accent: Color) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            lines.push(Line::from(""));
            continue;
        }
        if let Some(heading) = trimmed
            .strip_prefix("#### ")
            .or_else(|| trimmed.strip_prefix("### "))
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            lines.push(Line::from(Span::styled(
                heading.trim().to_string(),
                Style::default()
                    .fg(pal.text_primary)
                    .add_modifier(Modifier::BOLD),
            )));
            continue;
        }
        let leading_spaces = raw_line.chars().take_while(|c| *c == ' ').count();
        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            let indent = " ".repeat((leading_spaces / 2).min(2) * 2);
            let mut spans = vec![
                Span::raw(indent),
                Span::styled("• ", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
            ];
            spans.extend(parse_inline_markdown(item.trim(), pal, accent));
            lines.push(Line::from(spans));
            continue;
        }
        lines.push(Line::from(parse_inline_markdown(trimmed, pal, accent)));
    }
    lines
}

fn parse_inline_markdown(mut input: &str, pal: &Palette, accent: Color) -> Vec<Span<'static>> {
    let regular = Style::default().fg(pal.text_secondary);
    let bold = Style::default()
        .fg(pal.text_primary)
        .add_modifier(Modifier::BOLD);
    let code = Style::default().fg(accent).bg(pal.bg_inset);
    let mut out = Vec::new();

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
            out.push(Span::styled(input.to_string(), regular));
            break;
        };
        if pos > 0 {
            out.push(Span::styled(input[..pos].to_string(), regular));
        }
        let rest = &input[pos + delim.len()..];
        if let Some(end) = rest.find(delim) {
            let style = if delim == "**" { bold } else { code };
            out.push(Span::styled(rest[..end].to_string(), style));
            input = &rest[end + delim.len()..];
        } else {
            out.push(Span::styled(delim.to_string(), regular));
            input = rest;
        }
    }
    out
}

fn status_span(app: &AppRuntime, tick: usize, pal: &Palette) -> Span<'static> {
    if app.running_count > 0 {
        return Span::styled(
            "● RUNNING",
            Style::default().fg(pal.ok).add_modifier(Modifier::BOLD),
        );
    }
    match &app.phase {
        AppPhase::Checking => Span::styled(
            format!("{} SYNCING", SPINNER[tick % SPINNER.len()]),
            Style::default().fg(pal.busy),
        ),
        AppPhase::Downloading { downloaded, total } => {
            let pct = if *total > 0 {
                format!("{}%", ((*downloaded as f32 / *total as f32) * 100.0).min(100.0) as u32)
            } else {
                "...".to_string()
            };
            Span::styled(
                format!("{} DL {}", SPINNER[tick % SPINNER.len()], pct),
                Style::default().fg(pal.busy).add_modifier(Modifier::BOLD),
            )
        }
        AppPhase::Installing => Span::styled(
            format!("{} DEPLOYING", SPINNER[tick % SPINNER.len()]),
            Style::default().fg(pal.busy).add_modifier(Modifier::BOLD),
        ),
        AppPhase::Error(_) => Span::styled(
            "● SYNC ERROR",
            Style::default().fg(pal.err).add_modifier(Modifier::BOLD),
        ),
        AppPhase::Idle => match app.status() {
            AppStatus::UpToDate => Span::styled(
                "● OPERATIONAL",
                Style::default().fg(pal.ok).add_modifier(Modifier::BOLD),
            ),
            AppStatus::UpdateAvailable => Span::styled(
                "● UPDATE",
                Style::default().fg(pal.warn).add_modifier(Modifier::BOLD),
            ),
            AppStatus::NotInstalled => {
                Span::styled("● AVAILABLE", Style::default().fg(pal.info))
            }
            _ => Span::styled("● IDLE", Style::default().fg(pal.text_muted)),
        },
    }
}

fn spec_line(label: &str, value: &str, pal: &Palette, val_color: Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{:<12} ", label),
            Style::default().fg(pal.text_muted),
        ),
        Span::styled(value.to_string(), Style::default().fg(val_color)),
    ])
}

fn key_span(key: &str, label: &str, pal: &Palette) -> Vec<Span<'static>> {
    vec![
        Span::styled(
            format!(" {} ", key),
            Style::default()
                .fg(pal.primary_fg)
                .bg(pal.border_strong)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {} ", label), Style::default().fg(pal.text_muted)),
    ]
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn estimate_wrapped_lines(lines: &[Line<'_>], width: u16) -> usize {
    let w = width.max(1) as usize;
    lines
        .iter()
        .map(|l| {
            let len: usize = l.spans.iter().map(|s| s.content.chars().count()).sum();
            len.max(1).div_ceil(w)
        })
        .sum()
}

fn shorten_home(path: &Path) -> String {
    let home = home_dir();
    if let Ok(rel) = path.strip_prefix(&home) {
        format!("~/{}", rel.display())
    } else {
        path.display().to_string()
    }
}

fn validate_https_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("https://") {
        return Err("Only https:// URLs are allowed".to_string());
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '&' | '|' | ';' | '`'))
    {
        return Err("Invalid characters in URL".to_string());
    }
    Ok(trimmed.to_string())
}

fn theme_label(theme: ThemeMode) -> &'static str {
    match theme {
        ThemeMode::Obsidian => "Obsidian",
        ThemeMode::Blueprint => "Blueprint",
        ThemeMode::Paper => "Paper",
        ThemeMode::System => "System",
    }
}

fn sort_label(sort: SortOrder) -> &'static str {
    match sort {
        SortOrder::Suite => "Suite",
        SortOrder::Name => "Name",
        SortOrder::Status => "Status",
        SortOrder::ReleaseDate => "Released",
    }
}

fn variant_label(v: ChimSimVariant) -> &'static str {
    match v {
        ChimSimVariant::Ai => "AI (Qwen2.5)",
        ChimSimVariant::NoAi => "No AI",
    }
}

fn on_off(v: bool) -> &'static str {
    if v {
        "ON"
    } else {
        "OFF"
    }
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Terminal<CrosstermBackend<io::Stdout>>> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        Terminal::new(backend)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
    }
}

pub fn run() -> Result<(), String> {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
        prev_hook(info);
    }));

    let _guard = TerminalGuard;
    let mut terminal = TerminalGuard::enter().map_err(|e| format!("Terminal init failed: {}", e))?;
    let mut app = TuiApp::new();

    if app.state.settings.auto_check_on_start {
        app.spawn_check_all();
    }
    if let Some(first_id) = app.selected_id() {
        app.maybe_fetch_changelog(first_id, false);
    }

    let mut last_tick = Instant::now();
    loop {
        app.drain_events();
        terminal
            .draw(|f| app.render(f))
            .map_err(|e| format!("Terminal draw failed: {}", e))?;

        let poll_wait = if app.any_busy() {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(200)
        };
        if event::poll(poll_wait).map_err(|e| format!("Input poll failed: {}", e))? {
            if let Event::Key(key) = event::read().map_err(|e| format!("Input read failed: {}", e))?
            {
                app.handle_key(key);
            }
        }

        if last_tick.elapsed() >= Duration::from_millis(90) {
            app.tick = app.tick.wrapping_add(1);
            last_tick = Instant::now();
        }
        if app.should_quit {
            break;
        }
    }

    app.persist();
    drop(terminal);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn buffer_text(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn tui_renders_wide_compact_themes_and_all_modals() {
        let mut app = TuiApp::new();
        if let Some(chim) = app.apps.get_mut(&AppId::ChimSim) {
            chim.installed = Some(DetectedInstall {
                version: "0.7.0".to_string(),
                path: PathBuf::from("/home/u/.local/bin/chimsim"),
                kind: InstallKind::Binary,
                writable: true,
                sha256_verified: true,
                shadowed_paths: Vec::new(),
                variant: Some(ChimSimVariant::Ai),
            });
            chim.release = Some(ReleaseInfo {
                tag_name: "v0.8.0".to_string(),
                version: "0.8.0".to_string(),
                title: "ChimSim v0.8.0".to_string(),
                notes: "## Notes\n- **Faster** solver".to_string(),
                published_at: "2026-12-20T12:00:00Z".to_string(),
                html_url: "https://github.com/polychroms/ChimSim/releases/tag/v0.8.0".to_string(),
                asset_name: "ChimSim-v0.8.0-linux-x86_64-ai.tar.gz".to_string(),
                download_url: String::new(),
                asset_size: 12 * 1024 * 1024,
                expected_sha256: None,
                source_label: "GitHub".to_string(),
            });
            chim.changelog = ChangelogState::Loaded(vec![ChangelogEntry {
                tag_name: "v0.8.0".to_string(),
                version: "0.8.0".to_string(),
                title: "ChimSim v0.8.0".to_string(),
                body: "## Highlights\n- Added **GPU** via `wgpu`\n- Unmatched **tail".to_string(),
                published_at: "2026-12-20T12:00:00Z".to_string(),
                html_url: "https://github.com/polychroms/ChimSim/releases/tag/v0.8.0".to_string(),
                prerelease: false,
            }]);
        }

        let mut wide = Terminal::new(TestBackend::new(124, 34)).unwrap();
        for theme in [ThemeMode::Obsidian, ThemeMode::Blueprint, ThemeMode::Paper] {
            app.state.settings.theme = theme;
            wide.draw(|f| app.render(f)).unwrap();
            let txt = buffer_text(&wide);
            assert!(txt.contains("POLY-PHYSIM"));
            assert!(txt.contains("Liquid Rust"));
            assert!(txt.contains("CHANGELOG"));
        }

        let mut compact = Terminal::new(TestBackend::new(80, 24)).unwrap();
        compact.draw(|f| app.render(f)).unwrap();
        assert!(buffer_text(&compact).contains("LAB REGISTRY"));

        app.modal = Some(ActiveModal::Details(AppId::ChimSim));
        wide.draw(|f| app.render(f)).unwrap();
        let det = buffer_text(&wide);
        assert!(det.contains("Highlights"));
        assert!(det.contains("LATEST"));
        assert!(det.contains("wgpu"));

        app.modal = Some(ActiveModal::Settings);
        wide.draw(|f| app.render(f)).unwrap();
        assert!(buffer_text(&wide).contains("Observatory Settings"));

        app.modal = Some(ActiveModal::ConfirmUninstall(AppId::ChimSim));
        wide.draw(|f| app.render(f)).unwrap();
        assert!(buffer_text(&wide).contains("Confirm Uninstall"));

        app.modal = Some(ActiveModal::Help);
        wide.draw(|f| app.render(f)).unwrap();
        assert!(buffer_text(&wide).contains("Keyboard Shortcuts"));
    }

    #[test]
    fn markdown_parser_handles_headings_bullets_bold_and_code() {
        let pal = Palette::for_theme(ResolvedTheme::Obsidian);
        let lines = render_markdown_lines(
            "## Top\n- **Fast** `wgpu` solver\n  - nested\nunmatched **tail",
            &pal,
            pal.primary,
        );
        assert_eq!(lines.len(), 4);
        let flat = |l: &Line<'_>| -> String {
            l.spans.iter().map(|s| s.content.as_ref()).collect()
        };
        assert_eq!(flat(&lines[0]), "Top");
        assert_eq!(flat(&lines[1]), "• Fast wgpu solver");
        assert_eq!(flat(&lines[2]), "  • nested");
        assert_eq!(flat(&lines[3]), "unmatched **tail");
    }

    #[test]
    fn filter_and_search_narrow_visible_apps() {
        let mut app = TuiApp::new();
        app.search = "chem".to_string();
        assert!(app.visible_apps().contains(&AppId::ChimSim));
        assert!(!app.visible_apps().contains(&AppId::LiquidRust));

        app.search.clear();
        app.filter = FilterTab::Updates;
        for a in app.apps.values_mut() {
            a.installed = None;
            a.release = None;
        }
        assert!(app.visible_apps().is_empty());
    }
}
