use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    System,
    #[default]
    #[serde(alias = "Dark")]
    Obsidian,
    Blueprint,
    #[serde(alias = "Light")]
    Paper,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Grid,
    Table,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortOrder {
    #[default]
    Suite,
    Name,
    Status,
    ReleaseDate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallKind {
    #[default]
    Binary,
    AppImage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChimSimVariant {
    #[default]
    Ai,
    NoAi,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstallRecord {
    pub version: String,
    pub path: PathBuf,
    #[serde(default)]
    pub kind: InstallKind,
    #[serde(default)]
    pub mtime_secs: u64,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub sha256_verified: bool,
    #[serde(default)]
    pub variant: Option<ChimSimVariant>,
    #[serde(default)]
    pub managed_files: Vec<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub view: ViewMode,
    #[serde(default)]
    pub sort: SortOrder,
    #[serde(default = "default_true")]
    pub auto_check_on_start: bool,
    #[serde(default = "default_true")]
    pub auto_update_launcher: bool,
    #[serde(default = "default_true")]
    pub desktop_integration: bool,
    #[serde(default = "default_install_dir")]
    pub install_dir: PathBuf,
    #[serde(default)]
    pub chimsim_variant: ChimSimVariant,
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            view: ViewMode::Grid,
            sort: SortOrder::Suite,
            auto_check_on_start: true,
            auto_update_launcher: true,
            desktop_integration: true,
            install_dir: default_install_dir(),
            chimsim_variant: ChimSimVariant::Ai,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LauncherState {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub installed: BTreeMap<String, InstallRecord>,
    #[serde(default)]
    pub last_check_epoch: Option<u64>,
}

pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg(target_os = "linux")]
pub fn xdg_data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local").join("share"))
}

pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_dir()
            .join("Library")
            .join("Application Support")
            .join("Physim Launcher")
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(home_dir)
            .join("PhysimLauncher")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        xdg_data_home().join("physim-launcher")
    }
}

pub fn default_install_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(home_dir)
            .join("Programs")
            .join("Physim")
    }
    #[cfg(target_os = "macos")]
    {
        let sys_bin = PathBuf::from("/usr/local/bin");
        let probe = sys_bin.join(format!(".physim-probe.{}", std::process::id()));
        if fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok()
        {
            let _ = fs::remove_file(&probe);
            sys_bin
        } else {
            home_dir().join(".local").join("bin")
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        home_dir().join(".local").join("bin")
    }
}

pub fn state_file_path() -> PathBuf {
    data_dir().join("state.json")
}

pub fn load_state() -> LauncherState {
    let path = state_file_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return LauncherState::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_state(state: &LauncherState) -> Result<(), String> {
    let dir = data_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed creating '{}': {}", dir.display(), e))?;
    let path = state_file_path();
    let tmp = dir.join(format!(".state.json.tmp.{}", std::process::id()));
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| format!("Failed serializing launcher state: {}", e))?;
    fs::write(&tmp, json).map_err(|e| format!("Failed writing state file: {}", e))?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed replacing state file: {}", e)
    })
}
