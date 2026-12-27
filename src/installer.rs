use crate::catalog::{normalize_version, AppId, AppMeta};
#[cfg(target_os = "linux")]
use crate::catalog::compare_versions;
use crate::release::ReleaseInfo;
use crate::state::{
    default_install_dir, home_dir, ChimSimVariant, InstallKind, InstallRecord, LauncherState,
    Settings,
};
use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tar::Archive;
use zip::ZipArchive;

#[derive(Clone, Debug)]
pub struct DetectedInstall {
    pub version: String,
    pub path: PathBuf,
    pub kind: InstallKind,
    pub writable: bool,
    pub shadowed_paths: Vec<PathBuf>,
    pub sha256_verified: bool,
    pub variant: Option<ChimSimVariant>,
}

pub fn detect_chimsim_variant_from_name(name: &str) -> Option<ChimSimVariant> {
    let lower = name.to_ascii_lowercase();
    // Check "-no-ai" before "-ai" because "-no-ai" contains "-ai".
    if lower.contains("-no-ai") {
        Some(ChimSimVariant::NoAi)
    } else if lower.contains("-ai") {
        Some(ChimSimVariant::Ai)
    } else {
        None
    }
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Spawns `cmd`, reaps the child in a background thread, and invokes `on_exit` once it terminates.
fn spawn_reaped_with_exit<F>(mut cmd: Command, on_exit: F) -> std::io::Result<u32>
where
    F: FnOnce() + Send + 'static,
{
    let mut child = cmd.spawn()?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
        on_exit();
    });
    Ok(pid)
}

/// Spawns `cmd` and reaps the child in a background thread so closed apps never remain `<defunct>` zombies.
fn spawn_reaped(cmd: Command) -> std::io::Result<u32> {
    spawn_reaped_with_exit(cmd, || {})
}

fn file_mtime_and_size(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::metadata(path) else {
        return (0, 0);
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (mtime, meta.len())
}

fn is_user_writable(path: &Path) -> bool {
    let target_dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    if !target_dir.exists() {
        return target_dir
            .ancestors()
            .find(|p| p.exists())
            .is_some_and(dir_writable);
    }
    dir_writable(target_dir)
}

fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".physim-write-probe.{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn parse_liquid_rust_version_output(out: &str) -> Option<String> {
    let line = out.lines().next()?.trim();
    let token = line.split_whitespace().last()?;
    let ver = normalize_version(token);
    (!ver.is_empty()).then_some(ver)
}

pub fn parse_rssim_help_output(out: &str) -> Option<String> {
    let line = out.lines().next()?.trim();
    let token = line.split_whitespace().last()?;
    let ver = normalize_version(token);
    if ver.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        Some(ver)
    } else {
        None
    }
}

pub fn parse_appimage_version(file_name: &str, prefixes: &[&str]) -> Option<String> {
    for prefix in prefixes {
        if let Some(rest) = file_name.strip_prefix(prefix) {
            let ver = rest
                .split("-linux")
                .next()
                .and_then(|s| s.split("-x86_64").next())
                .and_then(|s| s.split("-aarch64").next())?;
            let clean = normalize_version(ver);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn run_capture_with_timeout(path: &Path, arg: &str, timeout: Duration) -> Option<String> {
    let mut child = Command::new(path)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let output = child.wait_with_output().ok()?;
                return Some(String::from_utf8_lossy(&output.stdout).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => return None,
        }
    }
}

fn probe_version(meta: &AppMeta, path: &Path, kind: InstallKind) -> String {
    if kind == InstallKind::AppImage && !meta.appimage_prefixes.is_empty() {
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            if let Some(ver) = parse_appimage_version(name, meta.appimage_prefixes) {
                return ver;
            }
        }
    }
    match meta.id {
        AppId::Rssim => {
            // rssim exits cleanly on --help (does not accept --version without starting GUI).
            if let Some(out) = run_capture_with_timeout(path, "--help", Duration::from_secs(2)) {
                if let Some(ver) = parse_rssim_help_output(&out) {
                    return ver;
                }
            }
        }
        AppId::ChimSim => {
            // ChimSim starts eframe immediately on launch without --version/--help flags.
        }
        AppId::LiquidRust
        | AppId::RustedPhysics
        | AppId::LightLab
        | AppId::ParticleLab
        | AppId::TesserCalc
        | AppId::TextileRust => {
            if let Some(out) = run_capture_with_timeout(path, "--version", Duration::from_secs(2)) {
                if let Some(ver) = parse_liquid_rust_version_output(&out) {
                    return ver;
                }
            }
        }
    }
    "unknown".to_string()
}

#[cfg(target_os = "linux")]
fn find_appimages(dir: &Path, prefixes: &[&str]) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !is_executable_file(&p) {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.ends_with(".AppImage") {
            if let Some(ver) = parse_appimage_version(name, prefixes) {
                found.push((ver, p));
            }
        }
    }
    found.sort_by(|a, b| compare_versions(&b.0, &a.0));
    found
}

fn candidate_search_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "linux")]
    {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join("bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/bin"));
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join("bin"));
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            let local = PathBuf::from(local);
            dirs.push(local.join("Programs").join("Physim"));
            dirs.push(local.join("Programs"));
        }
        dirs.push(home.join("bin"));
        dirs.push(home.join(".local").join("bin"));
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_env));
    }
    dirs
}

pub fn detect_app(meta: &AppMeta, state: &mut LauncherState) -> Option<DetectedInstall> {
    let home = home_dir();
    let exe_name = meta.exe_name();
    let mut candidates: Vec<(PathBuf, InstallKind)> = Vec::new();

    candidates.push((state.settings.install_dir.join(exe_name), InstallKind::Binary));
    if let Some(rec) = state.installed.get(meta.slug) {
        candidates.push((rec.path.clone(), rec.kind));
    }
    for dir in candidate_search_dirs(&home) {
        candidates.push((dir.join(exe_name), InstallKind::Binary));
    }
    #[cfg(target_os = "linux")]
    if !meta.appimage_prefixes.is_empty() {
        for dir in [home.join("Applications"), home.join("bin")] {
            for (_, p) in find_appimages(&dir, meta.appimage_prefixes) {
                candidates.push((p, InstallKind::AppImage));
            }
        }
    }

    let mut seen_canon = HashSet::new();
    let mut existing: Vec<(PathBuf, InstallKind)> = Vec::new();
    for (path, kind) in candidates {
        if !is_executable_file(&path) {
            continue;
        }
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if seen_canon.insert(canon) {
            existing.push((path, kind));
        }
    }

    let (primary_path, primary_kind) = existing.first()?.clone();
    let shadowed_paths = existing.into_iter().skip(1).map(|(p, _)| p).collect();

    let (mtime_secs, size_bytes) = file_mtime_and_size(&primary_path);
    let cached_rec = state.installed.get(meta.slug).cloned();
    let filename_variant = (meta.id == AppId::ChimSim)
        .then(|| {
            primary_path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(detect_chimsim_variant_from_name)
        })
        .flatten();

    let (version, sha256_verified, variant) = match cached_rec {
        Some(rec)
            if rec.path == primary_path
                && rec.mtime_secs == mtime_secs
                && rec.size_bytes == size_bytes
                && rec.version != "unknown" =>
        {
            (rec.version, rec.sha256_verified, filename_variant.or(rec.variant))
        }
        old_rec => {
            let version = probe_version(meta, &primary_path, primary_kind);
            let same_file = old_rec
                .as_ref()
                .filter(|r| r.path == primary_path && r.mtime_secs == mtime_secs && r.size_bytes == size_bytes);
            let variant = filename_variant.or_else(|| same_file.and_then(|r| r.variant));
            let managed_files = old_rec
                .as_ref()
                .filter(|r| r.path == primary_path)
                .map(|r| r.managed_files.clone())
                .unwrap_or_default();
            state.installed.insert(
                meta.slug.to_string(),
                InstallRecord {
                    version: version.clone(),
                    path: primary_path.clone(),
                    kind: primary_kind,
                    mtime_secs,
                    size_bytes,
                    sha256_verified: false,
                    variant,
                    managed_files,
                },
            );
            (version, false, variant)
        }
    };

    Some(DetectedInstall {
        version,
        writable: is_user_writable(&primary_path),
        path: primary_path,
        kind: primary_kind,
        shadowed_paths,
        sha256_verified,
        variant,
    })
}

struct ExtractedPayload {
    binary: Vec<u8>,
    icon_png: Option<Vec<u8>>,
    icon_svg: Option<Vec<u8>>,
}

fn extract_payload(
    meta: &AppMeta,
    asset_name: &str,
    raw_bytes: &[u8],
) -> Result<ExtractedPayload, String> {
    extract_payload_named(meta.slug, meta.bin_name, meta.exe_name(), asset_name, raw_bytes)
}

fn extract_payload_named(
    slug: &str,
    bin_name: &str,
    exe_name: &str,
    asset_name: &str,
    raw_bytes: &[u8],
) -> Result<ExtractedPayload, String> {
    let lower = asset_name.to_ascii_lowercase();
    let want_names = [exe_name, bin_name];

    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let gz = GzDecoder::new(Cursor::new(raw_bytes));
        let mut archive = Archive::new(gz);
        let entries = archive
            .entries()
            .map_err(|e| format!("Corrupt tar.gz archive '{}': {}", asset_name, e))?;

        let mut binary = None;
        let mut icon_png = None;
        let mut icon_svg = None;
        let png_name = format!("{}.png", slug);
        let svg_name = format!("{}.svg", slug);

        for entry_res in entries {
            let mut entry = entry_res.map_err(|e| format!("Archive entry error: {}", e))?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry
                .path()
                .map_err(|e| format!("Invalid path in archive: {}", e))?
                .into_owned();
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();

            if want_names.iter().any(|w| file_name.eq_ignore_ascii_case(w)) {
                let mut buf = Vec::new();
                entry
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("Failed reading '{}': {}", file_name, e))?;
                binary = Some(buf);
            } else if file_name.eq_ignore_ascii_case(&png_name) {
                let mut buf = Vec::new();
                if entry.read_to_end(&mut buf).is_ok() {
                    icon_png = Some(buf);
                }
            } else if file_name.eq_ignore_ascii_case(&svg_name) {
                let mut buf = Vec::new();
                if entry.read_to_end(&mut buf).is_ok() {
                    icon_svg = Some(buf);
                }
            }
        }

        let bin = binary.ok_or_else(|| {
            format!("Archive '{}' did not contain '{}'", asset_name, exe_name)
        })?;
        return Ok(ExtractedPayload {
            binary: bin,
            icon_png,
            icon_svg,
        });
    }

    if lower.ends_with(".zip") {
        let mut zip = ZipArchive::new(Cursor::new(raw_bytes))
            .map_err(|e| format!("Corrupt zip archive '{}': {}", asset_name, e))?;
        for i in 0..zip.len() {
            let mut entry = zip
                .by_index(i)
                .map_err(|e| format!("Zip entry error: {}", e))?;
            if entry.is_dir() {
                continue;
            }
            let enclosed = entry.mangled_name();
            let file_name = enclosed
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if want_names.iter().any(|w| file_name.eq_ignore_ascii_case(w))
                || file_name.eq_ignore_ascii_case(&format!("{}.exe", bin_name))
            {
                let mut bin = Vec::new();
                entry
                    .read_to_end(&mut bin)
                    .map_err(|e| format!("Failed extracting '{}': {}", file_name, e))?;
                return Ok(ExtractedPayload {
                    binary: bin,
                    icon_png: None,
                    icon_svg: None,
                });
            }
        }
        return Err(format!(
            "Zip archive '{}' did not contain '{}'",
            asset_name, exe_name
        ));
    }

    Ok(ExtractedPayload {
        binary: raw_bytes.to_vec(),
        icon_png: None,
        icon_svg: None,
    })
}

pub fn is_running_appimage() -> bool {
    std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty())
}

pub fn resolve_self_target() -> Result<(PathBuf, InstallKind), String> {
    if let Some(ai) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        return Ok((PathBuf::from(ai), InstallKind::AppImage));
    }
    let exe = std::env::current_exe()
        .map_err(|e| format!("Failed locating current executable: {}", e))?;
    #[cfg(target_os = "linux")]
    {
        let s = exe.to_string_lossy();
        if let Some(clean) = s.strip_suffix(" (deleted)") {
            return Ok((PathBuf::from(clean), InstallKind::Binary));
        }
    }
    Ok((exe, InstallKind::Binary))
}

pub fn self_update_writable() -> bool {
    resolve_self_target().is_ok_and(|(p, _)| is_user_writable(&p))
}

pub fn cleanup_old_self_binary() {
    if let Ok((exe, _)) = resolve_self_target() {
        #[cfg(windows)]
        {
            let _ = fs::remove_file(exe.with_extension("exe.old"));
        }
        #[cfg(not(windows))]
        let _ = exe;
    }
}

fn apply_self_update_named(
    slug: &str,
    bin_name: &str,
    exe_name: &str,
    release: &ReleaseInfo,
    raw_bytes: &[u8],
) -> Result<PathBuf, String> {
    let (target_path, _) = resolve_self_target()?;
    if !is_user_writable(&target_path) {
        return Err(format!(
            "Permission denied updating '{}'",
            target_path.display()
        ));
    }
    let payload =
        extract_payload_named(slug, bin_name, exe_name, &release.asset_name, raw_bytes)?;
    validate_executable(&payload.binary)?;
    write_atomic_file(&target_path, &payload.binary, 0o755)?;
    Ok(target_path)
}

pub fn apply_launcher_update(release: &ReleaseInfo, raw_bytes: &[u8]) -> Result<PathBuf, String> {
    let exe_name = if cfg!(windows) {
        "physim-launcher.exe"
    } else {
        "physim-launcher"
    };
    apply_self_update_named(
        "physim-launcher",
        "physim-launcher",
        exe_name,
        release,
        raw_bytes,
    )
}

#[cfg(feature = "cli")]
pub fn apply_launcher_cli_update(
    release: &ReleaseInfo,
    raw_bytes: &[u8],
) -> Result<PathBuf, String> {
    let exe_name = if cfg!(windows) {
        "physim-launcher-cli.exe"
    } else {
        "physim-launcher-cli"
    };
    apply_self_update_named(
        "physim-launcher-cli",
        "physim-launcher-cli",
        exe_name,
        release,
        raw_bytes,
    )
}

pub fn restart_self(target_exe: &Path) -> Result<(), String> {
    launch_app(target_exe, &[])?;
    std::process::exit(0);
}

fn validate_executable(bin: &[u8]) -> Result<(), String> {
    if bin.len() < 64 * 1024 {
        return Err("Extracted executable is unexpectedly small".to_string());
    }
    #[cfg(target_os = "linux")]
    if !bin.starts_with(b"\x7fELF") {
        return Err("Downloaded payload is not a valid Linux ELF executable".to_string());
    }
    #[cfg(target_os = "windows")]
    if !bin.starts_with(b"MZ") {
        return Err("Downloaded payload is not a valid Windows PE executable".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let magic = [bin[0], bin[1], bin[2], bin[3]];
        let valid_macho = matches!(
            magic,
            [0xCF, 0xFA, 0xED, 0xFE]
                | [0xFE, 0xED, 0xFA, 0xCF]
                | [0xCA, 0xFE, 0xBA, 0xBE]
                | [0xBE, 0xBA, 0xFE, 0xCA]
        );
        if !valid_macho {
            return Err("Downloaded payload is not a valid macOS Mach-O executable".to_string());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn prepare_macos_binary(path: &Path) {
    let _ = Command::new("/usr/bin/xattr")
        .args(["-d", "com.apple.quarantine"])
        .arg(path)
        .status();
    let _ = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(path)
        .status();
}

fn write_atomic_file(target: &Path, bytes: &[u8], unix_mode: u32) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("Invalid target path '{}'", target.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Failed creating '{}': {}", parent.display(), e))?;
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!(".{}.tmp.{}", name, std::process::id()));
    let mut file = fs::File::create(&tmp)
        .map_err(|e| format!("Failed creating '{}': {}", tmp.display(), e))?;
    file.write_all(bytes)
        .map_err(|e| format!("Failed writing '{}': {}", tmp.display(), e))?;
    file.sync_all()
        .map_err(|e| format!("Failed syncing '{}': {}", tmp.display(), e))?;
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(unix_mode))
            .map_err(|e| format!("Failed setting permissions on '{}': {}", tmp.display(), e))?;
    }
    #[cfg(not(unix))]
    let _ = unix_mode;

    #[cfg(target_os = "macos")]
    if unix_mode & 0o111 != 0 {
        prepare_macos_binary(&tmp);
    }

    #[cfg(windows)]
    {
        let old = target.with_extension("exe.old");
        let _ = fs::remove_file(&old);
        if fs::rename(&tmp, target).is_err() {
            if target.exists() {
                fs::rename(target, &old).map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    format!("Failed moving active executable aside: {}", e)
                })?;
            }
            if let Err(e) = fs::rename(&tmp, target) {
                let _ = fs::rename(&old, target);
                let _ = fs::remove_file(&tmp);
                return Err(format!("Failed installing '{}': {}", target.display(), e));
            }
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        fs::rename(&tmp, target).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("Failed installing '{}': {}", target.display(), e)
        })
    }
}

#[cfg(target_os = "linux")]
fn desktop_quote_exec(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw.contains(' ') {
        format!("\"{}\"", raw)
    } else {
        raw.into_owned()
    }
}

#[cfg(target_os = "linux")]
fn install_desktop_entries(
    meta: &AppMeta,
    bin_path: &Path,
    icon_png: Option<&[u8]>,
    icon_svg: Option<&[u8]>,
) -> Vec<PathBuf> {
    let mut managed = Vec::new();
    let data = crate::state::xdg_data_home();
    let apps_dir = data.join("applications");
    let icon_256 = data.join("icons/hicolor/256x256/apps");
    let icon_svg_dir = data.join("icons/hicolor/scalable/apps");

    let png_bytes = icon_png.unwrap_or(meta.icon_png);
    let png_dest = icon_256.join(format!("{}.png", meta.slug));
    if write_atomic_file(&png_dest, png_bytes, 0o644).is_ok() {
        managed.push(png_dest);
    }

    if let Some(svg) = icon_svg.or(meta.icon_svg) {
        let svg_dest = icon_svg_dir.join(format!("{}.svg", meta.slug));
        if write_atomic_file(&svg_dest, svg, 0o644).is_ok() {
            managed.push(svg_dest);
        }
    }

    let exec = desktop_quote_exec(bin_path);
    match meta.id {
        AppId::LiquidRust => {
            let desktop_3d = format!(
                "[Desktop Entry]\nName=Liquid Rust\nGenericName=3D Fluid Simulator\nComment=High-Performance 3D SPH Fluid Simulator (GPU Accelerated)\nExec={exec}\nIcon=liquid-rust\nTerminal=false\nType=Application\nCategories=Graphics;Science;Simulation;Physics;\nKeywords=fluid;liquid;simulation;3d;physics;sph;water;gpu;\nStartupNotify=true\nStartupWMClass=liquid-rust\nX-Physim-Launcher-Managed=true\n"
            );
            let path_3d = apps_dir.join("liquid-rust.desktop");
            if write_atomic_file(&path_3d, desktop_3d.as_bytes(), 0o644).is_ok() {
                managed.push(path_3d);
            }
        }
        AppId::Rssim
        | AppId::RustedPhysics
        | AppId::LightLab
        | AppId::ParticleLab
        | AppId::TesserCalc
        | AppId::TextileRust
        | AppId::ChimSim => {
            let desktop = match meta.id {
                AppId::Rssim => format!(
                    "[Desktop Entry]\nType=Application\nName=Rusted Space Simulation\nGenericName=Shock & Continuum Physics Simulator\nComment=Vulkan GPU Continuum Elasto-Plastic & Reactive Shock Physics Simulator\nExec={exec}\nIcon=rssim\nStartupWMClass=rssim\nCategories=Science;Physics;Simulation;\nTerminal=false\nX-Physim-Launcher-Managed=true\n"
                ),
                AppId::RustedPhysics => format!(
                    "[Desktop Entry]\nType=Application\nName=Rusted Physics\nGenericName=2D School Physics Simulator\nComment=Modern 2D physics simulation studio and CLI with bodies, forces, springs, cables, pulleys, motors, and buoyancy\nExec={exec} %F\nIcon=rusted-physics\nTerminal=false\nStartupNotify=true\nStartupWMClass=rusted-physics\nCategories=Science;Physics;\nKeywords=physics;simulation;mechanics;forces;springs;cables;pulleys;buoyancy;rusted-physics;\nX-Physim-Launcher-Managed=true\n"
                ),
                AppId::LightLab => format!(
                    "[Desktop Entry]\nType=Application\nName=LightLab\nGenericName=Scientific Optics Simulator\nComment=Precision 2D/3D optical bench with Sellmeier dispersion, Fresnel polarization, ABCD paraxial analysis, and wavefront OPD diagnostics\nExec={exec}\nIcon=lightlab\nTerminal=false\nStartupNotify=true\nStartupWMClass=lightlab\nCategories=Science;Physics;\nKeywords=optics;light;lens;mirror;prism;refraction;raytracing;physics;sellmeier;fresnel;\nX-Physim-Launcher-Managed=true\n"
                ),
                AppId::ParticleLab => format!(
                    "[Desktop Entry]\nType=Application\nName=ParticleLab\nGenericName=3D Particle & Quantum Physics Studio\nComment=3D quantum wavefunctions, relativistic particle traps, Standard Model collider events, and kinetic gas studio\nExec={exec}\nIcon=particlelab\nTerminal=false\nStartupNotify=true\nStartupWMClass=particlelab\nCategories=Science;Physics;\nKeywords=particle;quantum;orbital;wavefunction;tunneling;collider;higgs;relativity;cyclotron;tokamak;physics;\nX-Physim-Launcher-Managed=true\n"
                ),
                AppId::TesserCalc => format!(
                    "[Desktop Entry]\nType=Application\nName=TesserCalc\nGenericName=2D / 3D / 4D Graphical Calculator\nComment=Interactive 2D, 3D, and 4D graphical calculator in Rust with SO(4) rotation and implicit surfaces\nExec={exec}\nIcon=tessercalc\nTerminal=false\nStartupNotify=true\nStartupWMClass=tessercalc\nCategories=Science;Math;\nKeywords=calculator;graph;plot;2d;3d;4d;tesseract;math;surface;implicit;polar;\nX-Physim-Launcher-Managed=true\n"
                ),
                AppId::TextileRust => format!(
                    "[Desktop Entry]\nType=Application\nName=Textile Rust\nGenericName=3D Cloth Simulation Studio\nComment=Real-time 3D XPBD cloth simulation studio with OpenGL PBR rendering and Blender exports\nExec={exec}\nIcon=textile-rust\nTerminal=false\nStartupNotify=true\nStartupWMClass=textile-rust\nCategories=Science;Physics;\nKeywords=cloth;physics;xpbd;simulation;3d;blender;pbr;mesh;fabric;\nX-Physim-Launcher-Managed=true\n"
                ),
                AppId::ChimSim => format!(
                    "[Desktop Entry]\nType=Application\nName=ChimSim\nGenericName=Chemistry Calculator\nComment=Pure-Rust 2D chemistry equation & experiment calculator with periodic table and stoichiometry\nExec={exec}\nIcon=chimsim\nTerminal=false\nStartupNotify=true\nStartupWMClass=ChimSim\nCategories=Education;Science;Chemistry;\nKeywords=chemistry;stoichiometry;periodic-table;equations;redox;\nX-Physim-Launcher-Managed=true\n"
                ),
                AppId::LiquidRust => unreachable!(),
            };
            let path = apps_dir.join(format!("{}.desktop", meta.slug));
            if write_atomic_file(&path, desktop.as_bytes(), 0o644).is_ok() {
                managed.push(path);
            }
        }
    }

    let mut desktop_db_cmd = Command::new("update-desktop-database");
    desktop_db_cmd
        .arg(&apps_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = spawn_reaped(desktop_db_cmd);

    let mut icon_cache_cmd = Command::new("gtk-update-icon-cache");
    icon_cache_cmd
        .args(["-q", "-t", "-f"])
        .arg(data.join("icons/hicolor"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = spawn_reaped(icon_cache_cmd);

    managed
}

#[cfg(target_os = "windows")]
fn create_windows_shortcut(lnk: &Path, target: &Path, args: &str) -> bool {
    let esc = |s: &str| s.replace('\'', "''");
    let script = format!(
        "$s=(New-Object -COM WScript.Shell).CreateShortcut('{}');$s.TargetPath='{}';$s.Arguments='{}';$s.Save()",
        esc(&lnk.to_string_lossy()),
        esc(&target.to_string_lossy()),
        esc(args)
    );
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "windows")]
fn install_desktop_entries(
    meta: &AppMeta,
    bin_path: &Path,
    _icon_png: Option<&[u8]>,
    _icon_svg: Option<&[u8]>,
) -> Vec<PathBuf> {
    let mut managed = Vec::new();
    let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) else {
        return managed;
    };
    let start_dir = PathBuf::from(appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Physim");
    if fs::create_dir_all(&start_dir).is_err() {
        return managed;
    }

    match meta.id {
        AppId::LiquidRust => {
            let lnk3d = start_dir.join("Liquid Rust.lnk");
            if create_windows_shortcut(&lnk3d, bin_path, "") {
                managed.push(lnk3d);
            }
        }
        AppId::Rssim
        | AppId::RustedPhysics
        | AppId::LightLab
        | AppId::ParticleLab
        | AppId::TesserCalc
        | AppId::TextileRust
        | AppId::ChimSim => {
            let lnk = start_dir.join(format!("{}.lnk", meta.full_name));
            if create_windows_shortcut(&lnk, bin_path, "") {
                managed.push(lnk);
            }
        }
    }
    managed
}

#[cfg(target_os = "macos")]
fn install_desktop_entries(
    _meta: &AppMeta,
    _bin_path: &Path,
    _icon_png: Option<&[u8]>,
    _icon_svg: Option<&[u8]>,
) -> Vec<PathBuf> {
    Vec::new()
}

pub fn install_release(
    meta: &AppMeta,
    release: &ReleaseInfo,
    raw_bytes: &[u8],
    existing: Option<&DetectedInstall>,
    settings: &Settings,
) -> Result<InstallRecord, String> {
    let payload = extract_payload(meta, &release.asset_name, raw_bytes)?;
    validate_executable(&payload.binary)?;

    let is_appimage = cfg!(target_os = "linux")
        && release
            .asset_name
            .to_ascii_lowercase()
            .ends_with(".appimage");
    let kind = if is_appimage {
        InstallKind::AppImage
    } else {
        InstallKind::Binary
    };

    let target_path = if is_appimage {
        let dir = existing
            .filter(|e| e.kind == InstallKind::AppImage && e.writable)
            .and_then(|e| e.path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| home_dir().join("Applications"));
        dir.join(&release.asset_name)
    } else if let Some(ex) = existing.filter(|e| e.kind == InstallKind::Binary && e.writable) {
        if settings.install_dir == default_install_dir() {
            ex.path.clone()
        } else {
            settings.install_dir.join(meta.exe_name())
        }
    } else {
        settings.install_dir.join(meta.exe_name())
    };

    write_atomic_file(&target_path, &payload.binary, 0o755)?;

    if is_appimage {
        if let Some(ex) = existing.filter(|e| e.kind == InstallKind::AppImage && e.writable) {
            if ex.path != target_path {
                let _ = fs::remove_file(&ex.path);
            }
        }
    }

    let managed_files = if settings.desktop_integration {
        install_desktop_entries(
            meta,
            &target_path,
            payload.icon_png.as_deref(),
            payload.icon_svg.as_deref(),
        )
    } else {
        Vec::new()
    };

    let (mtime_secs, size_bytes) = file_mtime_and_size(&target_path);
    let variant = (meta.id == AppId::ChimSim)
        .then(|| detect_chimsim_variant_from_name(&release.asset_name))
        .flatten();
    Ok(InstallRecord {
        version: release.version.clone(),
        path: target_path,
        kind,
        mtime_secs,
        size_bytes,
        sha256_verified: release.expected_sha256.is_some(),
        variant,
        managed_files,
    })
}

pub fn launch_app_with_exit<F>(
    path: &Path,
    extra_args: &[&str],
    on_exit: F,
) -> Result<(), String>
where
    F: FnOnce() + Send + 'static,
{
    if !is_executable_file(path) {
        return Err(format!("Executable not found at '{}'", path.display()));
    }
    let mut cmd = Command::new(path);
    cmd.args(extra_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    cmd.env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .env_remove("OWD")
        .env_remove("LD_LIBRARY_PATH");

    spawn_reaped_with_exit(cmd, on_exit)
        .map(|_| ())
        .map_err(|e| format!("Failed to launch '{}': {}", path.display(), e))
}

pub fn launch_app(path: &Path, extra_args: &[&str]) -> Result<(), String> {
    launch_app_with_exit(path, extra_args, || {})
}

pub fn uninstall_app(
    meta: &AppMeta,
    existing: Option<&DetectedInstall>,
    record: Option<&InstallRecord>,
) -> Result<(), String> {
    if let Some(ex) = existing {
        if !ex.writable {
            return Err(format!(
                "'{}' requires administrator permissions to remove",
                ex.path.display()
            ));
        }
        fs::remove_file(&ex.path)
            .map_err(|e| format!("Failed removing '{}': {}", ex.path.display(), e))?;
    }

    let files_to_clean: Vec<PathBuf> = record
        .map(|r| r.managed_files.clone())
        .unwrap_or_default();

    for f in files_to_clean {
        if f.exists() {
            let _ = fs::remove_file(&f);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let apps = crate::state::xdg_data_home().join("applications");
        let p = apps.join(format!("{}.desktop", meta.slug));
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
        if meta.id == AppId::LiquidRust {
            let p2d = apps.join("liquid-rust-2d.desktop");
            if p2d.exists() {
                let _ = fs::remove_file(&p2d);
            }
        }
        let mut desktop_db_cmd = Command::new("update-desktop-database");
        desktop_db_cmd
            .arg(&apps)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = spawn_reaped(desktop_db_cmd);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = meta;
    Ok(())
}

pub fn open_url_or_folder(target: &str) {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(target)
            .env_remove("APPIMAGE")
            .env_remove("APPDIR")
            .env_remove("LD_LIBRARY_PATH")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = spawn_reaped(cmd);
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = spawn_reaped(cmd);
    }

    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = spawn_reaped(cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    #[test]
    fn parses_app_version_outputs() {
        assert_eq!(
            parse_liquid_rust_version_output("liquid-rust 1.0.1\n").as_deref(),
            Some("1.0.1")
        );
        assert_eq!(
            parse_rssim_help_output("Rusted Space Simulation (rssim) v0.10.0\nVulkan GPU...\n")
                .as_deref(),
            Some("0.10.0")
        );
        assert_eq!(
            parse_appimage_version(
                "Rusted_Space_Simulation-0.10.0-x86_64.AppImage",
                &["Rusted_Space_Simulation-"]
            )
            .as_deref(),
            Some("0.10.0")
        );
        assert_eq!(
            parse_appimage_version(
                "LightLab-1.0.0-x86_64_6babb4e73318a44c6be660ee4dde2e9b.AppImage",
                &["LightLab-"]
            )
            .as_deref(),
            Some("1.0.0")
        );
        assert_eq!(
            parse_appimage_version(
                "Rusted_Physics-0.4.0-aarch64.AppImage",
                &["Rusted_Physics-", "Plane-"]
            )
            .as_deref(),
            Some("0.4.0")
        );
        assert_eq!(
            parse_appimage_version(
                "ParticleLab-1.0.0-x86_64.AppImage",
                &["ParticleLab-"]
            )
            .as_deref(),
            Some("1.0.0")
        );
        assert_eq!(
            parse_appimage_version(
                "TesserCalc-1.0.0-x86_64.AppImage",
                &["TesserCalc-"]
            )
            .as_deref(),
            Some("1.0.0")
        );
        assert_eq!(
            parse_liquid_rust_version_output("tessercalc 1.0.0\n").as_deref(),
            Some("1.0.0")
        );
        assert_eq!(
            parse_appimage_version(
                "Textile_Rust-0.1.0-x86_64.AppImage",
                &["Textile_Rust-"]
            )
            .as_deref(),
            Some("0.1.0")
        );
        assert_eq!(
            parse_liquid_rust_version_output("textile-rust 0.1.0\n").as_deref(),
            Some("0.1.0")
        );
        assert_eq!(
            parse_appimage_version("ChimSim-v0.3.0-linux-x86_64.AppImage", &["ChimSim-"])
                .as_deref(),
            Some("0.3.0")
        );
        assert_eq!(
            parse_appimage_version("ChimSim-v0.3.2-linux-x86_64-ai.AppImage", &["ChimSim-"])
                .as_deref(),
            Some("0.3.2")
        );
        assert_eq!(
            detect_chimsim_variant_from_name("ChimSim-v0.3.2-linux-x86_64-no-ai.AppImage"),
            Some(ChimSimVariant::NoAi)
        );
        assert_eq!(
            detect_chimsim_variant_from_name("ChimSim-v0.3.2-linux-x86_64-ai.tar.gz"),
            Some(ChimSimVariant::Ai)
        );
        assert_eq!(
            detect_chimsim_variant_from_name("ChimSim-v0.3.0-linux-x86_64.AppImage"),
            None
        );
    }

    #[test]
    fn extracts_binary_from_tar_gz_and_zip() {
        let mut fake_elf = b"\x7fELF".to_vec();
        fake_elf.resize(70 * 1024, 0x90);

        let tar_gz_bytes = {
            let enc = GzEncoder::new(Vec::new(), Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_size(fake_elf.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(
                    &mut header,
                    "rssim-v0.10.0-x86_64-linux/rssim",
                    fake_elf.as_slice(),
                )
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap()
        };

        let tar_payload = extract_payload(
            AppId::Rssim.meta(),
            "rssim-v0.10.0-x86_64-linux.tar.gz",
            &tar_gz_bytes,
        )
        .unwrap();
        assert_eq!(tar_payload.binary.len(), fake_elf.len());

        let mut fake_pe = b"MZ".to_vec();
        fake_pe.resize(70 * 1024, 0x90);
        let zip_bytes = {
            let mut buf = Cursor::new(Vec::new());
            {
                let mut zw = zip::ZipWriter::new(&mut buf);
                let opts = zip::write::SimpleFileOptions::default();
                zw.start_file("rssim-v0.10.0-x86_64-windows/rssim.exe", opts)
                    .unwrap();
                zw.write_all(&fake_pe).unwrap();
                zw.finish().unwrap();
            }
            buf.into_inner()
        };

        let zip_payload = extract_payload(
            AppId::Rssim.meta(),
            "rssim-v0.10.0-x86_64-windows.zip",
            &zip_bytes,
        )
        .unwrap();
        assert_eq!(zip_payload.binary.len(), fake_pe.len());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spawn_reaped_leaves_no_zombie_process() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "exit 0"]);
        let exited = Arc::new(AtomicBool::new(false));
        let exited_bg = Arc::clone(&exited);
        let pid = spawn_reaped_with_exit(cmd, move || {
            exited_bg.store(true, Ordering::Release);
        })
        .expect("spawn /bin/sh");
        let proc_stat = format!("/proc/{pid}/stat");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if fs::read_to_string(&proc_stat).is_err() && exited.load(Ordering::Acquire) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "child {pid} did not reap and invoke exit callback cleanly: stat={:?} exited={}",
            fs::read_to_string(&proc_stat),
            exited.load(Ordering::Acquire)
        );
    }
}
