use crate::catalog::{
    compare_versions, format_bytes, format_release_date, format_relative_age, AppId, AppMeta,
};
use crate::installer::{
    apply_launcher_update, detect_app, install_release, is_running_appimage, launch_app_with_exit,
    open_url_or_folder, resolve_self_target, restart_self, self_update_writable, uninstall_app,
    DetectedInstall,
};
use crate::release::{
    download_and_verify, fetch_launcher_release, fetch_latest_release_with_variant, ReleaseInfo,
    LAUNCHER_GITHUB_REPO, LAUNCHER_VERSION,
};
use crate::state::{
    default_install_dir, home_dir, load_state, now_epoch_secs, save_state, ChimSimVariant,
    InstallKind, LauncherState, Settings, SortOrder, ThemeMode, ViewMode,
};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(target_os = "linux")]
use tauri::Manager;
use tauri::{AppHandle, Emitter, State};

const PROGRESS_THROTTLE: Duration = Duration::from_millis(65);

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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum AppStatus {
    UpToDate,
    UpdateAvailable,
    NotInstalled,
    Downloading,
    Installing,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SyncButtonMode {
    Sync,
    Syncing,
    UpdateAndRestart,
    Updating,
}

struct AppRuntime {
    meta: &'static AppMeta,
    installed: Option<DetectedInstall>,
    release: Option<ReleaseInfo>,
    phase: AppPhase,
    cancel: Option<Arc<AtomicBool>>,
    running_count: usize,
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
}

struct Core {
    state: LauncherState,
    apps: HashMap<AppId, AppRuntime>,
    banner: Option<BannerDto>,
    initial_check_triggered: bool,
    self_update: SelfUpdatePhase,
    self_cancel: Option<Arc<AtomicBool>>,
    self_restart_after: bool,
    self_banner_dismissed: bool,
}

impl Core {
    fn new() -> Self {
        let mut state = load_state();
        let mut apps = HashMap::new();
        for id in AppId::ALL {
            let meta = id.meta();
            let installed = detect_app(meta, &mut state);
            apps.insert(
                id,
                AppRuntime {
                    meta,
                    installed,
                    release: None,
                    phase: AppPhase::Idle,
                    cancel: None,
                    running_count: 0,
                },
            );
        }
        let _ = save_state(&state);
        Self {
            state,
            apps,
            banner: None,
            initial_check_triggered: false,
            self_update: SelfUpdatePhase::Idle,
            self_cancel: None,
            self_restart_after: false,
            self_banner_dismissed: false,
        }
    }

    fn persist(&mut self) {
        if let Err(e) = save_state(&self.state) {
            self.banner = Some(BannerDto {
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

    fn snapshot(&self) -> SnapshotDto {
        let self_writable = self_update_writable();
        let apps_checking = self
            .apps
            .values()
            .any(|a| matches!(a.phase, AppPhase::Checking));
        let btn_mode = sync_button_mode(
            &self.self_update,
            self_writable,
            self.self_restart_after,
            apps_checking,
        );
        let apps = AppId::ALL
            .into_iter()
            .filter_map(|id| self.apps.get(&id))
            .map(|app| app_to_dto(app, self.state.settings.chimsim_variant))
            .collect();
        let last_check_label = self
            .state
            .last_check_epoch
            .map(|ts| format_relative_age(now_epoch_secs(), ts).to_ascii_lowercase());

        SnapshotDto {
            settings: self.state.settings.clone(),
            install_dir_display: shorten_home(&self.state.settings.install_dir),
            apps,
            last_check_label,
            any_checking: apps_checking,
            banner: self.banner.clone(),
            self_update: self_update_to_dto(&self.self_update),
            self_banner_dismissed: self.self_banner_dismissed,
            self_writable,
            sync_button_mode: btn_mode,
        }
    }
}

struct SharedCore(Arc<Mutex<Core>>);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BannerDto {
    message: String,
    is_error: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DirPresetDto {
    label: String,
    path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapDto {
    version: &'static str,
    os: &'static str,
    arch: &'static str,
    running_appimage: bool,
    self_writable: bool,
    self_target: Option<String>,
    default_install_dir: String,
    dir_presets: Vec<DirPresetDto>,
    icons: HashMap<&'static str, String>,
    snapshot: SnapshotDto,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotDto {
    settings: Settings,
    install_dir_display: String,
    apps: Vec<AppDto>,
    last_check_label: Option<String>,
    any_checking: bool,
    banner: Option<BannerDto>,
    self_update: SelfUpdateDto,
    self_banner_dismissed: bool,
    self_writable: bool,
    sync_button_mode: SyncButtonMode,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct InstalledDto {
    version: String,
    path: String,
    display_path: String,
    kind: InstallKind,
    writable: bool,
    sha256_verified: bool,
    variant: Option<ChimSimVariant>,
    shadowed_paths: Vec<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseDto {
    tag_name: String,
    version: String,
    title: String,
    notes: String,
    published_at: String,
    formatted_date: String,
    asset_name: String,
    asset_size: u64,
    formatted_size: String,
    has_sha256: bool,
    source_label: String,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PhaseDto {
    Idle,
    Checking,
    Downloading {
        downloaded: u64,
        total: u64,
        #[serde(rename = "downloadedLabel")]
        downloaded_label: String,
        #[serde(rename = "totalLabel")]
        total_label: String,
    },
    Installing,
    Error {
        message: String,
    },
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SelfUpdateDto {
    Idle,
    Checking,
    UpToDate {
        version: String,
    },
    Available {
        release: ReleaseDto,
    },
    Downloading {
        version: String,
        downloaded: u64,
        total: u64,
        #[serde(rename = "downloadedLabel")]
        downloaded_label: String,
        #[serde(rename = "totalLabel")]
        total_label: String,
    },
    Ready {
        version: String,
    },
    Error {
        message: String,
    },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AppDto {
    slug: &'static str,
    index_label: &'static str,
    title_prefix: &'static str,
    title_accent: &'static str,
    full_name: &'static str,
    accent_rgb: [u8; 3],
    tagline: &'static str,
    subtitle: &'static str,
    discipline: &'static str,
    engine_label: &'static str,
    description: &'static str,
    status: AppStatus,
    running: bool,
    has_update: bool,
    variant_mismatch: bool,
    selected_variant: Option<ChimSimVariant>,
    version_summary: String,
    installed: Option<InstalledDto>,
    release: Option<ReleaseDto>,
    phase: PhaseDto,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsPatch {
    theme: Option<ThemeMode>,
    view: Option<ViewMode>,
    sort: Option<SortOrder>,
    auto_check_on_start: Option<bool>,
    auto_update_launcher: Option<bool>,
    desktop_integration: Option<bool>,
    install_dir: Option<String>,
    chimsim_variant: Option<ChimSimVariant>,
}

fn parse_app_id(slug: &str) -> Result<AppId, String> {
    AppId::ALL
        .into_iter()
        .find(|id| id.slug() == slug)
        .ok_or_else(|| format!("Unknown simulator '{}'", slug))
}

fn release_to_dto(rel: &ReleaseInfo) -> ReleaseDto {
    ReleaseDto {
        tag_name: rel.tag_name.clone(),
        version: rel.version.clone(),
        title: rel.title.clone(),
        notes: rel.notes.clone(),
        published_at: rel.published_at.clone(),
        formatted_date: format_release_date(&rel.published_at),
        asset_name: rel.asset_name.clone(),
        asset_size: rel.asset_size,
        formatted_size: format_bytes(rel.asset_size),
        has_sha256: rel.expected_sha256.is_some(),
        source_label: rel.source_label.clone(),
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
        (None, None) if matches!(phase, AppPhase::Checking) => "Checking...".to_string(),
        (None, None) => "Not installed".to_string(),
    }
}

fn app_to_dto(app: &AppRuntime, chimsim_variant: ChimSimVariant) -> AppDto {
    let phase = match &app.phase {
        AppPhase::Idle => PhaseDto::Idle,
        AppPhase::Checking => PhaseDto::Checking,
        AppPhase::Downloading { downloaded, total } => PhaseDto::Downloading {
            downloaded: *downloaded,
            total: *total,
            downloaded_label: format_bytes(*downloaded),
            total_label: if *total > 0 {
                format_bytes(*total)
            } else {
                String::new()
            },
        },
        AppPhase::Installing => PhaseDto::Installing,
        AppPhase::Error(message) => PhaseDto::Error {
            message: message.clone(),
        },
    };
    let installed = app.installed.as_ref().map(|i| InstalledDto {
        version: i.version.clone(),
        path: i.path.to_string_lossy().into_owned(),
        display_path: shorten_home(&i.path),
        kind: i.kind,
        writable: i.writable,
        sha256_verified: i.sha256_verified,
        variant: i.variant,
        shadowed_paths: i
            .shadowed_paths
            .iter()
            .map(|p| shorten_home(p))
            .collect(),
    });
    let selected_variant = (app.meta.id == AppId::ChimSim).then_some(chimsim_variant);
    AppDto {
        slug: app.meta.slug,
        index_label: app.meta.index_label,
        title_prefix: app.meta.title_prefix,
        title_accent: app.meta.title_accent,
        full_name: app.meta.full_name,
        accent_rgb: app.meta.accent_rgb,
        tagline: app.meta.tagline,
        subtitle: app.meta.subtitle,
        discipline: app.meta.discipline,
        engine_label: app.meta.engine_label,
        description: app.meta.description,
        status: app.status(),
        running: app.running_count > 0,
        has_update: app.has_update(),
        variant_mismatch: app.has_variant_mismatch(chimsim_variant),
        selected_variant,
        version_summary: format_version_summary(
            app.installed.as_ref(),
            app.release.as_ref(),
            &app.phase,
        ),
        installed,
        release: app.release.as_ref().map(release_to_dto),
        phase,
    }
}

fn self_update_to_dto(phase: &SelfUpdatePhase) -> SelfUpdateDto {
    match phase {
        SelfUpdatePhase::Idle => SelfUpdateDto::Idle,
        SelfUpdatePhase::Checking => SelfUpdateDto::Checking,
        SelfUpdatePhase::UpToDate(version) => SelfUpdateDto::UpToDate {
            version: version.clone(),
        },
        SelfUpdatePhase::Available(rel) => SelfUpdateDto::Available {
            release: release_to_dto(rel),
        },
        SelfUpdatePhase::Downloading {
            release,
            downloaded,
            total,
        } => SelfUpdateDto::Downloading {
            version: release.version.clone(),
            downloaded: *downloaded,
            total: *total,
            downloaded_label: format_bytes(*downloaded),
            total_label: if *total > 0 {
                format_bytes(*total)
            } else {
                String::new()
            },
        },
        SelfUpdatePhase::Ready { version, .. } => SelfUpdateDto::Ready {
            version: version.clone(),
        },
        SelfUpdatePhase::Error(message) => SelfUpdateDto::Error {
            message: message.clone(),
        },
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

fn emit_snapshot(app: &AppHandle, core: &Core) {
    let _ = app.emit("state", core.snapshot());
    if !core.apps.values().any(AppRuntime::is_busy)
        && !matches!(
            core.self_update,
            SelfUpdatePhase::Checking | SelfUpdatePhase::Downloading { .. }
        )
    {
        trim_heap();
    }
}

fn spawn_check_app(core_arc: &Arc<Mutex<Core>>, app_handle: &AppHandle, id: AppId) {
    let (meta, prefer_appimage, chimsim_variant) = {
        let mut core = core_arc.lock().unwrap_or_else(|e| e.into_inner());
        let chimsim_variant = core.state.settings.chimsim_variant;
        let Some(entry) = core.apps.get_mut(&id) else {
            return;
        };
        if entry.is_busy() {
            return;
        }
        entry.phase = AppPhase::Checking;
        let prefer = entry
            .installed
            .as_ref()
            .is_some_and(|i| i.kind == InstallKind::AppImage);
        let meta = entry.meta;
        emit_snapshot(app_handle, &core);
        (meta, prefer, chimsim_variant)
    };

    let core_bg = Arc::clone(core_arc);
    let handle_bg = app_handle.clone();
    std::thread::spawn(move || {
        let result = fetch_latest_release_with_variant(meta, prefer_appimage, chimsim_variant);
        let mut core = core_bg.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = core.apps.get_mut(&id) {
            match result {
                Ok(rel) => {
                    entry.release = Some(rel);
                    entry.phase = AppPhase::Idle;
                    core.state.last_check_epoch = Some(now_epoch_secs());
                    core.persist();
                }
                Err(e) => entry.phase = AppPhase::Error(e),
            }
        }
        emit_snapshot(&handle_bg, &core);
    });
}

fn spawn_install_or_update(core_arc: &Arc<Mutex<Core>>, app_handle: &AppHandle, id: AppId) {
    let setup = {
        let mut core = core_arc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = core.apps.get_mut(&id) else {
            return;
        };
        if entry.is_busy() {
            return;
        }
        let Some(release) = entry.release.clone() else {
            drop(core);
            spawn_check_app(core_arc, app_handle, id);
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        entry.cancel = Some(Arc::clone(&cancel));
        entry.phase = AppPhase::Downloading {
            downloaded: 0,
            total: release.asset_size,
        };
        let meta = entry.meta;
        let existing = entry.installed.clone();
        let settings = core.state.settings.clone();
        emit_snapshot(app_handle, &core);
        (meta, release, existing, settings, cancel)
    };

    let (meta, release, existing, settings, cancel) = setup;
    let core_bg = Arc::clone(core_arc);
    let handle_bg = app_handle.clone();
    std::thread::spawn(move || {
        let mut last_emit = Instant::now() - PROGRESS_THROTTLE;
        let dl_res = download_and_verify(&release, &cancel, |downloaded, total| {
            let done = total > 0 && downloaded >= total;
            if !done && last_emit.elapsed() < PROGRESS_THROTTLE {
                return;
            }
            last_emit = Instant::now();
            let mut core = core_bg.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = core.apps.get_mut(&id) {
                entry.phase = if done {
                    AppPhase::Installing
                } else {
                    AppPhase::Downloading { downloaded, total }
                };
            }
            emit_snapshot(&handle_bg, &core);
        });

        let result = match dl_res {
            Ok(bytes) => {
                {
                    let mut core = core_bg.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = core.apps.get_mut(&id) {
                        entry.phase = AppPhase::Installing;
                    }
                    emit_snapshot(&handle_bg, &core);
                }
                install_release(meta, &release, &bytes, existing.as_ref(), &settings)
            }
            Err(e) => Err(e),
        };

        let mut core = core_bg.lock().unwrap_or_else(|e| e.into_inner());
        let mut installed_info = None;
        if let Some(entry) = core.apps.get_mut(&id) {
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
            core.state.installed.insert(id.slug().to_string(), record);
            core.rescan();
            core.banner = Some(BannerDto {
                message: format!("{} is ready", name),
                is_error: false,
            });
        }
        emit_snapshot(&handle_bg, &core);
    });
}

fn spawn_self_apply(
    core_arc: &Arc<Mutex<Core>>,
    app_handle: &AppHandle,
    release: ReleaseInfo,
    restart_after: bool,
) {
    let cancel = {
        let mut core = core_arc.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(core.self_update, SelfUpdatePhase::Downloading { .. }) {
            if restart_after {
                core.self_restart_after = true;
                emit_snapshot(app_handle, &core);
            }
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        core.self_cancel = Some(Arc::clone(&cancel));
        core.self_restart_after = restart_after;
        core.self_banner_dismissed = false;
        core.self_update = SelfUpdatePhase::Downloading {
            release: release.clone(),
            downloaded: 0,
            total: release.asset_size,
        };
        emit_snapshot(app_handle, &core);
        cancel
    };

    let core_bg = Arc::clone(core_arc);
    let handle_bg = app_handle.clone();
    std::thread::spawn(move || {
        let mut last_emit = Instant::now() - PROGRESS_THROTTLE;
        let dl_res = download_and_verify(&release, &cancel, |downloaded, total| {
            let done = total > 0 && downloaded >= total;
            if !done && last_emit.elapsed() < PROGRESS_THROTTLE {
                return;
            }
            last_emit = Instant::now();
            let mut core = core_bg.lock().unwrap_or_else(|e| e.into_inner());
            if let SelfUpdatePhase::Downloading {
                downloaded: d,
                total: t,
                ..
            } = &mut core.self_update
            {
                *d = downloaded;
                *t = total;
            }
            emit_snapshot(&handle_bg, &core);
        });
        let result = match dl_res {
            Ok(bytes) => apply_launcher_update(&release, &bytes),
            Err(e) => Err(e),
        };
        let mut core = core_bg.lock().unwrap_or_else(|e| e.into_inner());
        core.self_cancel = None;
        let restart_now = core.self_restart_after;
        core.self_restart_after = false;
        match result {
            Ok(target) => {
                if restart_now {
                    if let Err(e) = restart_self(&target) {
                        core.self_banner_dismissed = false;
                        core.self_update = SelfUpdatePhase::Error(e);
                        emit_snapshot(&handle_bg, &core);
                    } else {
                        drop(core);
                        handle_bg.exit(0);
                    }
                    return;
                }
                core.self_banner_dismissed = false;
                core.banner = Some(BannerDto {
                    message: format!("Launcher v{} staged; restart to apply", release.version),
                    is_error: false,
                });
                core.self_update = SelfUpdatePhase::Ready {
                    version: release.version,
                    target,
                };
            }
            Err(e) => {
                core.self_banner_dismissed = false;
                core.self_update = if e == "Download cancelled" {
                    SelfUpdatePhase::Available(release)
                } else {
                    SelfUpdatePhase::Error(e)
                };
            }
        }
        emit_snapshot(&handle_bg, &core);
    });
}

fn spawn_self_check(core_arc: &Arc<Mutex<Core>>, app_handle: &AppHandle) {
    {
        let mut core = core_arc.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            core.self_update,
            SelfUpdatePhase::Checking
                | SelfUpdatePhase::Downloading { .. }
                | SelfUpdatePhase::Ready { .. }
        ) {
            return;
        }
        core.self_update = SelfUpdatePhase::Checking;
        emit_snapshot(app_handle, &core);
    }

    let running_appimage = is_running_appimage();
    let core_bg = Arc::clone(core_arc);
    let handle_bg = app_handle.clone();
    std::thread::spawn(move || {
        let result = fetch_launcher_release(running_appimage);
        let auto_apply = {
            let mut core = core_bg.lock().unwrap_or_else(|e| e.into_inner());
            let mut apply_rel = None;
            match result {
                Ok(rel) => {
                    if compare_versions(&rel.version, LAUNCHER_VERSION) == Ordering::Greater {
                        if core.state.settings.auto_update_launcher && self_update_writable() {
                            apply_rel = Some(rel);
                        } else {
                            core.self_banner_dismissed = false;
                            core.self_update = SelfUpdatePhase::Available(rel);
                        }
                    } else {
                        core.self_update = SelfUpdatePhase::UpToDate(rel.version);
                    }
                }
                Err(e) => {
                    core.self_banner_dismissed = false;
                    core.self_update = SelfUpdatePhase::Error(e);
                }
            }
            if apply_rel.is_none() {
                emit_snapshot(&handle_bg, &core);
            }
            apply_rel
        };
        if let Some(rel) = auto_apply {
            spawn_self_apply(&core_bg, &handle_bg, rel, false);
        }
    });
}

fn build_dir_presets() -> Vec<DirPresetDto> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut presets = vec![DirPresetDto {
        label: "Default".to_string(),
        path: default_install_dir().to_string_lossy().into_owned(),
    }];
    #[cfg(unix)]
    {
        presets.push(DirPresetDto {
            label: "~/.local/bin".to_string(),
            path: home_dir().join(".local").join("bin").to_string_lossy().into_owned(),
        });
        presets.push(DirPresetDto {
            label: "~/bin".to_string(),
            path: home_dir().join("bin").to_string_lossy().into_owned(),
        });
    }
    #[cfg(target_os = "macos")]
    presets.push(DirPresetDto {
        label: "/usr/local/bin".to_string(),
        path: "/usr/local/bin".to_string(),
    });
    presets
}

#[tauri::command]
fn get_bootstrap(shared: State<'_, SharedCore>) -> BootstrapDto {
    let core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    let mut icons = HashMap::with_capacity(AppId::ALL.len());
    for id in AppId::ALL {
        let meta = id.meta();
        icons.insert(
            meta.slug,
            format!("data:image/png;base64,{}", base64_encode(meta.icon_png)),
        );
    }
    let snapshot = core.snapshot();
    drop(core);

    BootstrapDto {
        version: LAUNCHER_VERSION,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        running_appimage: is_running_appimage(),
        self_writable: self_update_writable(),
        self_target: resolve_self_target().ok().map(|(p, _)| shorten_home(&p)),
        default_install_dir: default_install_dir().to_string_lossy().into_owned(),
        dir_presets: build_dir_presets(),
        icons,
        snapshot,
    }
}

#[tauri::command]
fn init_auto_check(app: AppHandle, shared: State<'_, SharedCore>) {
    let should_check = {
        let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
        if core.initial_check_triggered {
            return;
        }
        core.initial_check_triggered = true;
        core.state.settings.auto_check_on_start
    };
    if should_check {
        for id in AppId::ALL {
            spawn_check_app(&shared.0, &app, id);
        }
        spawn_self_check(&shared.0, &app);
    }
}

#[tauri::command]
fn sync_all(app: AppHandle, shared: State<'_, SharedCore>) {
    {
        let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
        core.rescan();
        emit_snapshot(&app, &core);
    }
    for id in AppId::ALL {
        spawn_check_app(&shared.0, &app, id);
    }
    spawn_self_check(&shared.0, &app);
}

#[tauri::command]
fn check_app(app: AppHandle, shared: State<'_, SharedCore>, slug: String) -> Result<(), String> {
    let id = parse_app_id(&slug)?;
    spawn_check_app(&shared.0, &app, id);
    Ok(())
}

#[tauri::command]
fn install_or_update(
    app: AppHandle,
    shared: State<'_, SharedCore>,
    slug: String,
) -> Result<(), String> {
    let id = parse_app_id(&slug)?;
    spawn_install_or_update(&shared.0, &app, id);
    Ok(())
}

#[tauri::command]
fn update_all(app: AppHandle, shared: State<'_, SharedCore>) {
    let targets: Vec<AppId> = {
        let core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
        AppId::ALL
            .into_iter()
            .filter(|id| core.apps.get(id).is_some_and(AppRuntime::has_update))
            .collect()
    };
    for id in targets {
        spawn_install_or_update(&shared.0, &app, id);
    }
}

#[tauri::command]
fn cancel_app(shared: State<'_, SharedCore>, slug: String) -> Result<(), String> {
    let id = parse_app_id(&slug)?;
    let core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(flag) = core.apps.get(&id).and_then(|a| a.cancel.as_ref()) {
        flag.store(true, AtomicOrdering::Relaxed);
    }
    Ok(())
}

fn finish_app_run(core: &mut Core, id: AppId, expected_banner: &str) {
    let still_running = if let Some(entry) = core.apps.get_mut(&id) {
        entry.running_count = entry.running_count.saturating_sub(1);
        entry.running_count > 0
    } else {
        false
    };
    if !still_running
        && core
            .banner
            .as_ref()
            .is_some_and(|b| !b.is_error && b.message == expected_banner)
    {
        core.banner = None;
    }
}

#[tauri::command]
fn launch_app_cmd(
    app: AppHandle,
    shared: State<'_, SharedCore>,
    slug: String,
) -> Result<(), String> {
    let id = parse_app_id(&slug)?;
    let (name, path) = {
        let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let (name, path) = {
            let entry = core.apps.get(&id).ok_or("Simulator not loaded")?;
            let inst = entry.installed.as_ref().ok_or("Simulator not installed")?;
            (entry.meta.full_name, inst.path.clone())
        };
        if let Some(entry) = core.apps.get_mut(&id) {
            entry.running_count += 1;
        }
        (name, path)
    };
    let expected_banner = format!("Launched {}", name);
    let banner_for_exit = expected_banner.clone();
    let core_bg = Arc::clone(&shared.0);
    let handle_bg = app.clone();
    let launched = launch_app_with_exit(&path, &[], move || {
        let mut core = core_bg.lock().unwrap_or_else(|e| e.into_inner());
        finish_app_run(&mut core, id, &banner_for_exit);
        emit_snapshot(&handle_bg, &core);
    });
    let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    match launched {
        Ok(()) => {
            if core.apps.get(&id).is_some_and(|a| a.running_count > 0) {
                core.banner = Some(BannerDto {
                    message: expected_banner,
                    is_error: false,
                });
            }
        }
        Err(e) => {
            finish_app_run(&mut core, id, &expected_banner);
            core.banner = Some(BannerDto {
                message: e,
                is_error: true,
            });
        }
    }
    emit_snapshot(&app, &core);
    Ok(())
}

#[tauri::command]
fn uninstall_app_cmd(
    app: AppHandle,
    shared: State<'_, SharedCore>,
    slug: String,
) -> Result<(), String> {
    let id = parse_app_id(&slug)?;
    let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    let meta = id.meta();
    let existing = core.apps.get(&id).and_then(|a| a.installed.clone());
    let record = core.state.installed.get(meta.slug).cloned();
    match uninstall_app(meta, existing.as_ref(), record.as_ref()) {
        Ok(()) => {
            core.state.installed.remove(meta.slug);
            core.rescan();
            if let Some(entry) = core.apps.get_mut(&id) {
                entry.phase = AppPhase::Idle;
            }
            core.banner = Some(BannerDto {
                message: format!("Uninstalled {}", meta.full_name),
                is_error: false,
            });
        }
        Err(e) => {
            core.banner = Some(BannerDto {
                message: e,
                is_error: true,
            });
        }
    }
    emit_snapshot(&app, &core);
    Ok(())
}

#[tauri::command]
fn update_settings(app: AppHandle, shared: State<'_, SharedCore>, patch: SettingsPatch) {
    let variant_changed = {
        let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut dir_changed = false;
        let mut variant_changed = false;
        if let Some(theme) = patch.theme {
            core.state.settings.theme = theme;
        }
        if let Some(view) = patch.view {
            core.state.settings.view = view;
        }
        if let Some(sort) = patch.sort {
            core.state.settings.sort = sort;
        }
        if let Some(v) = patch.auto_check_on_start {
            core.state.settings.auto_check_on_start = v;
        }
        if let Some(v) = patch.auto_update_launcher {
            core.state.settings.auto_update_launcher = v;
        }
        if let Some(v) = patch.desktop_integration {
            core.state.settings.desktop_integration = v;
        }
        if let Some(variant) = patch.chimsim_variant {
            if variant != core.state.settings.chimsim_variant {
                core.state.settings.chimsim_variant = variant;
                variant_changed = true;
                if let Some(entry) = core.apps.get_mut(&AppId::ChimSim) {
                    if !entry.is_busy() {
                        entry.release = None;
                    }
                }
            }
        }
        if let Some(dir) = patch.install_dir {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                let next = PathBuf::from(trimmed);
                if next != core.state.settings.install_dir {
                    core.state.settings.install_dir = next;
                    dir_changed = true;
                }
            }
        }
        if dir_changed {
            core.rescan();
        } else {
            core.persist();
        }
        emit_snapshot(&app, &core);
        variant_changed
    };
    if variant_changed {
        spawn_check_app(&shared.0, &app, AppId::ChimSim);
    }
}

#[tauri::command]
fn check_self_update(app: AppHandle, shared: State<'_, SharedCore>) {
    spawn_self_check(&shared.0, &app);
}

#[tauri::command]
fn apply_self_update(app: AppHandle, shared: State<'_, SharedCore>, restart_after: bool) {
    let next = {
        let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
        match core.self_update.clone() {
            SelfUpdatePhase::Available(rel) => Some(Ok(rel)),
            SelfUpdatePhase::Downloading { .. } => {
                if restart_after {
                    core.self_restart_after = true;
                    emit_snapshot(&app, &core);
                }
                None
            }
            SelfUpdatePhase::Ready { target, .. } => Some(Err(target)),
            _ => None,
        }
    };
    match next {
        Some(Ok(rel)) => spawn_self_apply(&shared.0, &app, rel, restart_after),
        Some(Err(target)) => match restart_self(&target) {
            Ok(()) => app.exit(0),
            Err(e) => {
                let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                core.self_banner_dismissed = false;
                core.self_update = SelfUpdatePhase::Error(e);
                emit_snapshot(&app, &core);
            }
        },
        None => {}
    }
}

#[tauri::command]
fn cancel_self_update(shared: State<'_, SharedCore>) {
    let core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(flag) = &core.self_cancel {
        flag.store(true, AtomicOrdering::Relaxed);
    }
}

#[tauri::command]
fn dismiss_self_banner(app: AppHandle, shared: State<'_, SharedCore>) {
    let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    core.self_banner_dismissed = true;
    emit_snapshot(&app, &core);
}

#[tauri::command]
fn dismiss_banner(app: AppHandle, shared: State<'_, SharedCore>) {
    let mut core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    core.banner = None;
    emit_snapshot(&app, &core);
}

#[tauri::command]
fn open_target(
    shared: State<'_, SharedCore>,
    kind: String,
    slug: Option<String>,
) -> Result<(), String> {
    let core = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    let target = match kind.as_str() {
        "repo" => {
            let id = parse_app_id(slug.as_deref().unwrap_or_default())?;
            id.meta().github_url.to_string()
        }
        "launcher_repo" => format!("https://github.com/{}", LAUNCHER_GITHUB_REPO),
        "release" => {
            let id = parse_app_id(slug.as_deref().unwrap_or_default())?;
            let url = core
                .apps
                .get(&id)
                .and_then(|a| a.release.as_ref())
                .map(|r| r.html_url.as_str())
                .ok_or("No release URL available")?;
            validate_https_url(url)?
        }
        "launcher_release" => {
            let url = match &core.self_update {
                SelfUpdatePhase::Available(r) | SelfUpdatePhase::Downloading { release: r, .. } => {
                    r.html_url.as_str()
                }
                _ => return Err("No launcher release URL available".to_string()),
            };
            validate_https_url(url)?
        }
        "folder" => {
            let id = parse_app_id(slug.as_deref().unwrap_or_default())?;
            let dir = core
                .apps
                .get(&id)
                .and_then(|a| a.installed.as_ref())
                .and_then(|i| i.path.parent())
                .filter(|p| p.is_dir())
                .ok_or("Install folder not found")?;
            dir.to_string_lossy().into_owned()
        }
        "install_dir" => {
            let dir = &core.state.settings.install_dir;
            if !dir.is_dir() {
                return Err("Install directory does not exist yet".to_string());
            }
            dir.to_string_lossy().into_owned()
        }
        _ => return Err("Unsupported open target".to_string()),
    };
    drop(core);
    open_url_or_folder(&target);
    Ok(())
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

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn run() {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
            std::env::set_var("MALLOC_ARENA_MAX", "2");
        }
    }
    let shared = SharedCore(Arc::new(Mutex::new(Core::new())));
    tauri::Builder::default()
        .manage(shared)
        .setup(|app| {
            #[cfg(target_os = "linux")]
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.with_webview(|platform| {
                    use webkit2gtk::{
                        CacheModel, SettingsExt, WebContextExt, WebViewExt,
                    };
                    let wv = platform.inner();
                    if let Some(ctx) = wv.context() {
                        ctx.set_cache_model(CacheModel::DocumentViewer);
                    }
                    if let Some(settings) = wv.settings() {
                        settings.set_enable_webgl(false);
                        settings.set_enable_webaudio(false);
                        settings.set_enable_media(false);
                        settings.set_enable_page_cache(false);
                    }
                });
            }
            let _ = app;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            init_auto_check,
            sync_all,
            check_app,
            install_or_update,
            update_all,
            cancel_app,
            launch_app_cmd,
            uninstall_app_cmd,
            update_settings,
            check_self_update,
            apply_self_update,
            cancel_self_update,
            dismiss_self_banner,
            dismiss_banner,
            open_target,
        ])
        .run(tauri::generate_context!())
        .expect("failed running Physim Launcher");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_release() -> ReleaseInfo {
        ReleaseInfo {
            tag_name: "v0.7.0".to_string(),
            version: "0.7.0".to_string(),
            title: "v0.7.0".to_string(),
            notes: String::new(),
            published_at: String::new(),
            html_url: "https://github.com/polychroms/physim-laucher/releases/tag/v0.7.0".to_string(),
            asset_name: "Physim_Launcher-0.7.0-x86_64.AppImage".to_string(),
            download_url: String::new(),
            asset_size: 1024,
            expected_sha256: None,
            source_label: "GitHub".to_string(),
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
                    version: "0.7.0".to_string(),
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
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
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
                phase: AppPhase::Idle,
                cancel: None,
                running_count: 2,
            },
        );
        let mut core = Core {
            state: LauncherState::default(),
            apps,
            banner: Some(BannerDto {
                message: "Launched ChimSim".to_string(),
                is_error: false,
            }),
            initial_check_triggered: false,
            self_update: SelfUpdatePhase::Idle,
            self_cancel: None,
            self_restart_after: false,
            self_banner_dismissed: false,
        };

        finish_app_run(&mut core, AppId::ChimSim, "Launched ChimSim");
        assert_eq!(core.apps[&AppId::ChimSim].running_count, 1);
        assert!(core.banner.is_some());

        finish_app_run(&mut core, AppId::ChimSim, "Launched ChimSim");
        assert_eq!(core.apps[&AppId::ChimSim].running_count, 0);
        assert!(core.banner.is_none());

        // Never wipe unrelated banners (updates or errors).
        core.apps.get_mut(&AppId::ChimSim).unwrap().running_count = 1;
        core.banner = Some(BannerDto {
            message: "LightLab is ready".to_string(),
            is_error: false,
        });
        finish_app_run(&mut core, AppId::ChimSim, "Launched ChimSim");
        assert_eq!(core.apps[&AppId::ChimSim].running_count, 0);
        assert_eq!(
            core.banner.as_ref().map(|b| b.message.as_str()),
            Some("LightLab is ready")
        );
    }

    #[test]
    fn variant_mismatch_tracks_installed_chimsim_build_against_selection() {
        let mut runtime = AppRuntime {
            meta: AppId::ChimSim.meta(),
            installed: Some(DetectedInstall {
                version: "0.3.2".to_string(),
                path: PathBuf::from("/tmp/ChimSim-v0.3.2-linux-x86_64-ai.AppImage"),
                kind: InstallKind::AppImage,
                writable: true,
                shadowed_paths: Vec::new(),
                sha256_verified: true,
                variant: Some(ChimSimVariant::Ai),
            }),
            release: None,
            phase: AppPhase::Idle,
            cancel: None,
            running_count: 0,
        };
        assert!(!runtime.has_variant_mismatch(ChimSimVariant::Ai));
        assert!(runtime.has_variant_mismatch(ChimSimVariant::NoAi));

        runtime.installed.as_mut().unwrap().variant = None;
        assert!(!runtime.has_variant_mismatch(ChimSimVariant::NoAi));
    }
}
