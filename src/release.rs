use crate::catalog::{normalize_version, AppId, AppMeta};
use crate::state::{now_epoch_secs, ChimSimVariant};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

const USER_AGENT: &str = concat!("PhysimLauncher/", env!("CARGO_PKG_VERSION"));
pub const LAUNCHER_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const LAUNCHER_GITHUB_REPO: &str = "polychroms/physim-laucher";
static API_RATE_LIMIT_UNTIL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub title: String,
    pub notes: String,
    pub published_at: String,
    pub html_url: String,
    pub asset_name: String,
    pub download_url: String,
    pub asset_size: u64,
    pub expected_sha256: Option<String>,
    pub source_label: String,
}

#[derive(Clone, Debug)]
pub struct ChangelogEntry {
    pub tag_name: String,
    pub version: String,
    pub title: String,
    pub body: String,
    pub published_at: String,
    pub html_url: String,
    pub prerelease: bool,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

fn host_os() -> &'static str {
    std::env::consts::OS
}

fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

pub fn candidate_asset_names_with_variant(
    id: AppId,
    tag_name: &str,
    os: &str,
    arch: &str,
    prefer_appimage: bool,
    chimsim_variant: ChimSimVariant,
) -> Vec<String> {
    let ver = normalize_version(tag_name);
    let tag = if tag_name.starts_with('v') {
        tag_name.to_string()
    } else {
        format!("v{}", ver)
    };
    let slug = id.slug();
    let appimage_stem = match id {
        AppId::Rssim => Some("Rusted_Space_Simulation"),
        AppId::RustedPhysics => Some("Rusted_Physics"),
        AppId::LightLab => Some("LightLab"),
        AppId::ParticleLab => Some("ParticleLab"),
        AppId::TesserCalc => Some("TesserCalc"),
        AppId::TextileRust => Some("Textile_Rust"),
        AppId::ChimSim => Some("ChimSim"),
        AppId::LiquidRust => None,
    };

    match (id, os, arch) {
        (AppId::ChimSim, "linux", "x86_64" | "aarch64") => {
            let suffix = match chimsim_variant {
                ChimSimVariant::Ai => "-ai",
                ChimSimVariant::NoAi => "-no-ai",
            };
            let appimages = [
                format!("ChimSim-{}-linux-{}{}.AppImage", tag, arch, suffix),
                format!("ChimSim-{}-linux-{}.AppImage", tag, arch),
            ];
            let tars = [
                format!("ChimSim-{}-linux-{}{}.tar.gz", tag, arch, suffix),
                format!("ChimSim-{}-linux-{}.tar.gz", tag, arch),
            ];
            if prefer_appimage {
                appimages.into_iter().chain(tars).collect()
            } else {
                tars.into_iter().chain(appimages).collect()
            }
        }
        (AppId::ChimSim, "windows", "x86_64" | "aarch64") => {
            let suffix = match chimsim_variant {
                ChimSimVariant::Ai => "-ai",
                ChimSimVariant::NoAi => "-no-ai",
            };
            vec![
                format!("ChimSim-{}-windows-x86_64{}.zip", tag, suffix),
                format!("ChimSim-{}-windows-x86_64.zip", tag),
                "chimsim.exe".to_string(),
            ]
        }
        (AppId::ChimSim, _, _) => Vec::new(),
        (AppId::Rssim, "linux", "x86_64") => {
            let tar = format!("rssim-{}-x86_64-linux.tar.gz", tag);
            let appimage = format!("Rusted_Space_Simulation-{}-x86_64.AppImage", ver);
            if prefer_appimage {
                vec![appimage, tar, "rssim".to_string()]
            } else {
                vec![tar, appimage, "rssim".to_string()]
            }
        }
        (AppId::Rssim, "windows", "x86_64" | "aarch64") => vec![
            format!("rssim-{}-x86_64-windows.zip", tag),
            "rssim.exe".to_string(),
        ],
        (AppId::Rssim, _, _) => Vec::new(),
        (_, "linux", "x86_64" | "aarch64") => {
            let tar = format!("{}-linux-{}.tar.gz", slug, arch);
            if let Some(stem) = appimage_stem {
                let appimage = format!("{}-{}-{}.AppImage", stem, ver, arch);
                if prefer_appimage {
                    vec![appimage, tar]
                } else {
                    vec![tar, appimage]
                }
            } else {
                vec![tar]
            }
        }
        (_, "windows", "x86_64" | "aarch64") => vec![
            format!("{}-windows-x86_64.zip", slug),
            format!("{}.exe", slug),
        ],
        (_, "macos", "aarch64") => vec![
            format!("{}-macos-arm64.tar.gz", slug),
            format!("{}-macos-x86_64.tar.gz", slug),
        ],
        (_, "macos", "x86_64") => vec![
            format!("{}-macos-x86_64.tar.gz", slug),
            format!("{}-macos-arm64.tar.gz", slug),
        ],
        _ => Vec::new(),
    }
}

pub fn parse_sha256sums(contents: &str, asset_name: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let hash = parts.next()?.trim();
        let file = parts
            .next()?
            .trim()
            .trim_start_matches('*')
            .trim_start_matches("./");
        let base = file.rsplit('/').next().unwrap_or(file);
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && (file.eq_ignore_ascii_case(asset_name) || base.eq_ignore_ascii_case(asset_name))
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn shared_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(30))
            .user_agent(USER_AGENT)
            .build()
    })
}

fn fetch_sha256_for_asset(url: &str, asset_name: &str) -> Option<String> {
    let resp = shared_agent()
        .get(url)
        .timeout(Duration::from_secs(15))
        .call()
        .ok()?;
    let body = resp.into_string().ok()?;
    parse_sha256sums(&body, asset_name)
}

struct ReleaseTarget<'a> {
    slug: &'a str,
    full_name: &'a str,
    github_repo: &'a str,
}

pub fn launcher_candidate_assets(
    tag_name: &str,
    os: &str,
    arch: &str,
    prefer_appimage: bool,
) -> Vec<String> {
    let ver = normalize_version(tag_name);
    match (os, arch) {
        ("linux", "x86_64" | "aarch64") => {
            let appimage = format!("Physim_Launcher-{}-{}.AppImage", ver, arch);
            let tar = format!("physim-launcher-linux-{}.tar.gz", arch);
            if prefer_appimage {
                vec![appimage, tar]
            } else {
                vec![tar, appimage]
            }
        }
        ("windows", "x86_64" | "aarch64") => vec![
            "physim-launcher-windows-x86_64.zip".to_string(),
            "physim-launcher.exe".to_string(),
        ],
        ("macos", "aarch64") => vec![
            "physim-launcher-macos-arm64.tar.gz".to_string(),
            "physim-launcher-macos-x86_64.tar.gz".to_string(),
        ],
        ("macos", "x86_64") => vec![
            "physim-launcher-macos-x86_64.tar.gz".to_string(),
            "physim-launcher-macos-arm64.tar.gz".to_string(),
        ],
        _ => Vec::new(),
    }
}

fn github_api_get_json(api_url: &str) -> Result<String, String> {
    let now = now_epoch_secs();
    if now < API_RATE_LIMIT_UNTIL.load(Ordering::Relaxed) {
        return Err("GitHub API rate limit cached".to_string());
    }
    let resp = shared_agent()
        .get(api_url)
        .timeout(Duration::from_secs(20))
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| {
            if let ureq::Error::Status(403 | 429, ref err_resp) = e {
                let reset = err_resp
                    .header("x-ratelimit-reset")
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|&ts| ts > now)
                    .unwrap_or_else(|| now + 300);
                API_RATE_LIMIT_UNTIL.store(reset, Ordering::Relaxed);
            }
            format!("GitHub API failed: {}", e)
        })?;
    resp.into_string()
        .map_err(|e| format!("Invalid GitHub response: {}", e))
}

fn fetch_from_github_api(
    target: &ReleaseTarget<'_>,
    candidates_fn: &dyn Fn(&str, &str, &str) -> Vec<String>,
) -> Result<ReleaseInfo, String> {
    let api_url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        target.github_repo
    );
    let body = github_api_get_json(&api_url)?;
    let rel: GithubRelease =
        serde_json::from_str(&body).map_err(|e| format!("Invalid GitHub JSON: {}", e))?;

    let (os, arch) = (host_os(), host_arch());
    let candidates = candidates_fn(&rel.tag_name, os, arch);
    let asset = candidates
        .iter()
        .find_map(|want| rel.assets.iter().find(|a| a.name.eq_ignore_ascii_case(want)))
        .ok_or_else(|| {
            format!(
                "No {} {} release asset in {} ({})",
                os, arch, target.slug, rel.tag_name
            )
        })?;

    let expected_sha256 = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .and_then(|sum| fetch_sha256_for_asset(&sum.browser_download_url, &asset.name));

    let version = normalize_version(&rel.tag_name);
    let title = if rel.name.trim().is_empty() {
        format!("{} {}", target.full_name, rel.tag_name)
    } else {
        rel.name.trim().to_string()
    };

    Ok(ReleaseInfo {
        tag_name: rel.tag_name,
        version,
        title,
        notes: rel.body.trim().to_string(),
        published_at: rel.published_at,
        html_url: rel.html_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        expected_sha256,
        source_label: "GitHub".to_string(),
    })
}

fn fetch_from_github_redirect(
    target: &ReleaseTarget<'_>,
    candidates_fn: &dyn Fn(&str, &str, &str) -> Vec<String>,
) -> Result<ReleaseInfo, String> {
    let latest_url = format!("https://github.com/{}/releases/latest", target.github_repo);
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(15))
        .user_agent(USER_AGENT)
        .build();
    let resp = agent
        .get(&latest_url)
        .call()
        .map_err(|e| format!("GitHub redirect failed: {}", e))?;
    let location = resp
        .header("Location")
        .ok_or_else(|| "GitHub latest redirect missing Location header".to_string())?;
    let tag_name = location
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty() && *s != "releases")
        .ok_or_else(|| format!("Unexpected redirect URL: {}", location))?
        .to_string();

    let (os, arch) = (host_os(), host_arch());
    let candidates = candidates_fn(&tag_name, os, arch);
    let base_dl = format!(
        "https://github.com/{}/releases/download/{}",
        target.github_repo, tag_name
    );

    let probe_agent = shared_agent();
    let mut chosen: Option<(String, String, u64)> = None;
    for name in &candidates {
        let url = format!("{}/{}", base_dl, name);
        if let Ok(head) = probe_agent.head(&url).timeout(Duration::from_secs(15)).call() {
            let size = head
                .header("Content-Length")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            chosen = Some((name.clone(), url, size));
            break;
        }
    }
    let (asset_name, download_url, asset_size) = chosen.ok_or_else(|| {
        format!(
            "No {} {} release asset found at {}",
            os, arch, tag_name
        )
    })?;

    let sha_url = format!("{}/SHA256SUMS.txt", base_dl);
    let expected_sha256 = fetch_sha256_for_asset(&sha_url, &asset_name);

    Ok(ReleaseInfo {
        version: normalize_version(&tag_name),
        title: format!("{} {}", target.full_name, tag_name),
        notes: String::new(),
        published_at: String::new(),
        html_url: format!(
            "https://github.com/{}/releases/tag/{}",
            target.github_repo, tag_name
        ),
        tag_name,
        asset_name,
        download_url,
        asset_size,
        expected_sha256,
        source_label: "GitHub Redirect".to_string(),
    })
}

fn fetch_latest_for_target(
    target: &ReleaseTarget<'_>,
    candidates_fn: &dyn Fn(&str, &str, &str) -> Vec<String>,
) -> Result<ReleaseInfo, String> {
    match fetch_from_github_api(target, candidates_fn) {
        Ok(rel) => Ok(rel),
        Err(api_err) => fetch_from_github_redirect(target, candidates_fn)
            .map_err(|redir_err| format!("{} ({})", redir_err, api_err)),
    }
}

pub fn fetch_latest_release_with_variant(
    meta: &AppMeta,
    prefer_appimage: bool,
    chimsim_variant: ChimSimVariant,
) -> Result<ReleaseInfo, String> {
    let target = ReleaseTarget {
        slug: meta.slug,
        full_name: meta.full_name,
        github_repo: meta.github_repo,
    };
    fetch_latest_for_target(&target, &|tag, os, arch| {
        candidate_asset_names_with_variant(meta.id, tag, os, arch, prefer_appimage, chimsim_variant)
    })
}

pub fn parse_changelog_json(body: &str, full_name: &str) -> Result<Vec<ChangelogEntry>, String> {
    let releases: Vec<GithubRelease> =
        serde_json::from_str(body).map_err(|e| format!("Invalid GitHub JSON: {}", e))?;
    Ok(releases
        .into_iter()
        .filter(|r| !r.draft)
        .map(|r| {
            let version = normalize_version(&r.tag_name);
            let title = if r.name.trim().is_empty() {
                format!("{} {}", full_name, r.tag_name)
            } else {
                r.name.trim().to_string()
            };
            ChangelogEntry {
                tag_name: r.tag_name,
                version,
                title,
                body: r.body.trim().to_string(),
                published_at: r.published_at,
                html_url: r.html_url,
                prerelease: r.prerelease,
            }
        })
        .collect())
}

pub fn fetch_changelog(meta: &AppMeta) -> Result<Vec<ChangelogEntry>, String> {
    let api_url = format!(
        "https://api.github.com/repos/{}/releases?per_page=20",
        meta.github_repo
    );
    let body = github_api_get_json(&api_url)?;
    parse_changelog_json(&body, meta.full_name)
}

pub fn launcher_cli_candidate_assets(_tag_name: &str, os: &str, arch: &str) -> Vec<String> {
    match (os, arch) {
        ("linux", "x86_64" | "aarch64") => {
            vec![format!("physim-launcher-cli-linux-{}.tar.gz", arch)]
        }
        ("windows", "x86_64" | "aarch64") => vec![
            "physim-launcher-cli-windows-x86_64.zip".to_string(),
            "physim-launcher-cli.exe".to_string(),
        ],
        ("macos", "aarch64") => vec![
            "physim-launcher-cli-macos-arm64.tar.gz".to_string(),
            "physim-launcher-cli-macos-x86_64.tar.gz".to_string(),
        ],
        ("macos", "x86_64") => vec![
            "physim-launcher-cli-macos-x86_64.tar.gz".to_string(),
            "physim-launcher-cli-macos-arm64.tar.gz".to_string(),
        ],
        _ => Vec::new(),
    }
}

pub fn fetch_launcher_release(prefer_appimage: bool) -> Result<ReleaseInfo, String> {
    let target = ReleaseTarget {
        slug: "physim-launcher",
        full_name: "Physim Launcher",
        github_repo: LAUNCHER_GITHUB_REPO,
    };
    fetch_latest_for_target(&target, &|tag, os, arch| {
        launcher_candidate_assets(tag, os, arch, prefer_appimage)
    })
}

#[cfg(feature = "cli")]
pub fn fetch_launcher_cli_release() -> Result<ReleaseInfo, String> {
    let target = ReleaseTarget {
        slug: "physim-launcher-cli",
        full_name: "Physim Launcher CLI",
        github_repo: LAUNCHER_GITHUB_REPO,
    };
    fetch_latest_for_target(&target, &launcher_cli_candidate_assets)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:02x}", byte);
    }
    out
}

pub fn download_and_verify<F>(
    info: &ReleaseInfo,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<Vec<u8>, String>
where
    F: FnMut(u64, u64),
{
    let resp = shared_agent()
        .get(&info.download_url)
        .timeout(Duration::from_secs(120))
        .call()
        .map_err(|e| format!("Download failed: {}", e))?;

    let total = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(info.asset_size);

    let mut reader = resp.into_reader();
    let mut out = Vec::with_capacity(total.min(64 * 1024 * 1024) as usize);
    let mut buf = [0u8; 32 * 1024];
    let mut downloaded: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".to_string());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Network stream interrupted: {}", e))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        downloaded += n as u64;
        on_progress(downloaded, total.max(downloaded));
    }

    if out.len() < 64 * 1024 {
        return Err(format!(
            "Downloaded file is unexpectedly small ({} bytes)",
            out.len()
        ));
    }

    if let Some(expected) = &info.expected_sha256 {
        let actual = sha256_hex(&out);
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "SHA-256 checksum mismatch for {} (expected {}, got {})",
                info.asset_name, expected, actual
            ));
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sha256sums_correctly() {
        let sample = "\
deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef  rssim-v0.10.0-x86_64-linux.tar.gz
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef *Rusted_Space_Simulation-0.10.0-x86_64.AppImage
";
        assert_eq!(
            parse_sha256sums(sample, "rssim-v0.10.0-x86_64-linux.tar.gz").as_deref(),
            Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef")
        );
        assert_eq!(
            parse_sha256sums(sample, "Rusted_Space_Simulation-0.10.0-x86_64.AppImage").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(parse_sha256sums(sample, "missing.tar.gz"), None);
    }

    #[test]
    fn candidate_assets_match_all_os_conventions() {
        let candidate_asset_names = |id, tag, os, arch, appimg| {
            candidate_asset_names_with_variant(id, tag, os, arch, appimg, ChimSimVariant::Ai)
        };
        assert_eq!(
            candidate_asset_names(AppId::LiquidRust, "v1.0.1", "linux", "x86_64", false),
            vec!["liquid-rust-linux-x86_64.tar.gz"]
        );
        assert_eq!(
            candidate_asset_names(AppId::LiquidRust, "v1.0.1", "windows", "x86_64", false),
            vec!["liquid-rust-windows-x86_64.zip", "liquid-rust.exe"]
        );
        assert_eq!(
            candidate_asset_names(AppId::LiquidRust, "v1.0.1", "macos", "aarch64", false)[0],
            "liquid-rust-macos-arm64.tar.gz"
        );
        assert_eq!(
            candidate_asset_names(AppId::Rssim, "v0.10.0", "linux", "x86_64", false)[0],
            "rssim-v0.10.0-x86_64-linux.tar.gz"
        );
        assert_eq!(
            candidate_asset_names(AppId::Rssim, "v0.10.0", "linux", "x86_64", true)[0],
            "Rusted_Space_Simulation-0.10.0-x86_64.AppImage"
        );
        assert_eq!(
            candidate_asset_names(AppId::Rssim, "v0.10.0", "windows", "x86_64", false)[0],
            "rssim-v0.10.0-x86_64-windows.zip"
        );
        assert!(candidate_asset_names(AppId::Rssim, "v0.10.0", "macos", "aarch64", false).is_empty());
        assert_eq!(
            candidate_asset_names(AppId::RustedPhysics, "v0.4.0", "linux", "x86_64", false)[0],
            "rusted-physics-linux-x86_64.tar.gz"
        );
        assert_eq!(
            candidate_asset_names(AppId::RustedPhysics, "v0.4.0", "linux", "x86_64", true)[0],
            "Rusted_Physics-0.4.0-x86_64.AppImage"
        );
        assert_eq!(
            candidate_asset_names(AppId::LightLab, "v1.0.0", "linux", "x86_64", true)[0],
            "LightLab-1.0.0-x86_64.AppImage"
        );
        assert_eq!(
            candidate_asset_names(AppId::LightLab, "v1.0.0", "windows", "x86_64", false)[0],
            "lightlab-windows-x86_64.zip"
        );
        assert_eq!(
            candidate_asset_names(AppId::ParticleLab, "v1.0.0", "linux", "x86_64", false)[0],
            "particlelab-linux-x86_64.tar.gz"
        );
        assert_eq!(
            candidate_asset_names(AppId::ParticleLab, "v1.0.0", "linux", "x86_64", true)[0],
            "ParticleLab-1.0.0-x86_64.AppImage"
        );
        assert_eq!(
            candidate_asset_names(AppId::ParticleLab, "v1.0.0", "macos", "aarch64", false)[1],
            "particlelab-macos-x86_64.tar.gz"
        );
        assert_eq!(
            candidate_asset_names(AppId::TesserCalc, "v1.0.0", "linux", "x86_64", false)[0],
            "tessercalc-linux-x86_64.tar.gz"
        );
        assert_eq!(
            candidate_asset_names(AppId::TesserCalc, "v1.0.0", "linux", "x86_64", true)[0],
            "TesserCalc-1.0.0-x86_64.AppImage"
        );
        assert_eq!(
            candidate_asset_names(AppId::TesserCalc, "v1.0.0", "windows", "x86_64", false)[0],
            "tessercalc-windows-x86_64.zip"
        );
        assert_eq!(
            candidate_asset_names(AppId::TesserCalc, "v1.0.0", "macos", "aarch64", false)[0],
            "tessercalc-macos-arm64.tar.gz"
        );
        assert_eq!(
            candidate_asset_names(AppId::TextileRust, "v0.1.0", "linux", "x86_64", false)[0],
            "textile-rust-linux-x86_64.tar.gz"
        );
        assert_eq!(
            candidate_asset_names(AppId::TextileRust, "v0.1.0", "linux", "x86_64", true)[0],
            "Textile_Rust-0.1.0-x86_64.AppImage"
        );
        assert_eq!(
            candidate_asset_names(AppId::TextileRust, "v0.1.0", "windows", "x86_64", false)[0],
            "textile-rust-windows-x86_64.zip"
        );
        assert_eq!(
            candidate_asset_names(AppId::TextileRust, "v0.1.0", "macos", "aarch64", false)[0],
            "textile-rust-macos-arm64.tar.gz"
        );
        let chim_tar_ai = candidate_asset_names_with_variant(AppId::ChimSim, "v0.3.2", "linux", "x86_64", false, ChimSimVariant::Ai);
        assert_eq!(chim_tar_ai[0], "ChimSim-v0.3.2-linux-x86_64-ai.tar.gz");
        assert!(!chim_tar_ai.contains(&"ChimSim-v0.3.2-linux-x86_64-no-ai.tar.gz".to_string()));
        assert!(chim_tar_ai.contains(&"ChimSim-v0.3.2-linux-x86_64.tar.gz".to_string()));

        let chim_app_no_ai = candidate_asset_names_with_variant(AppId::ChimSim, "v0.3.2", "linux", "x86_64", true, ChimSimVariant::NoAi);
        assert_eq!(chim_app_no_ai[0], "ChimSim-v0.3.2-linux-x86_64-no-ai.AppImage");
        assert!(!chim_app_no_ai.contains(&"ChimSim-v0.3.2-linux-x86_64-ai.AppImage".to_string()));
        assert!(chim_app_no_ai.contains(&"ChimSim-v0.3.2-linux-x86_64.AppImage".to_string()));

        let chim_win_ai = candidate_asset_names_with_variant(AppId::ChimSim, "v0.3.2", "windows", "x86_64", false, ChimSimVariant::Ai);
        assert_eq!(chim_win_ai[0], "ChimSim-v0.3.2-windows-x86_64-ai.zip");
        let chim_win_no_ai = candidate_asset_names_with_variant(AppId::ChimSim, "v0.3.2", "windows", "x86_64", false, ChimSimVariant::NoAi);
        assert_eq!(chim_win_no_ai[0], "ChimSim-v0.3.2-windows-x86_64-no-ai.zip");
        assert!(candidate_asset_names(AppId::ChimSim, "v0.3.2", "macos", "aarch64", false).is_empty());
        assert_eq!(
            launcher_candidate_assets("v0.4.0", "linux", "x86_64", true)[0],
            "Physim_Launcher-0.4.0-x86_64.AppImage"
        );
        assert_eq!(
            launcher_candidate_assets("v0.4.0", "linux", "x86_64", false)[0],
            "physim-launcher-linux-x86_64.tar.gz"
        );
        assert_eq!(
            launcher_candidate_assets("v0.4.0", "windows", "x86_64", false)[0],
            "physim-launcher-windows-x86_64.zip"
        );
        assert_eq!(
            launcher_candidate_assets("v0.4.0", "macos", "aarch64", false)[0],
            "physim-launcher-macos-arm64.tar.gz"
        );
        assert_eq!(
            launcher_cli_candidate_assets("v0.12.0", "linux", "x86_64"),
            vec!["physim-launcher-cli-linux-x86_64.tar.gz"]
        );
        assert_eq!(
            launcher_cli_candidate_assets("v0.12.0", "windows", "x86_64")[0],
            "physim-launcher-cli-windows-x86_64.zip"
        );
        assert_eq!(
            launcher_cli_candidate_assets("v0.12.0", "macos", "aarch64")[0],
            "physim-launcher-cli-macos-arm64.tar.gz"
        );
    }

    #[test]
    fn parse_changelog_json_filters_drafts_and_defaults_title() {
        let sample = r#"[
            {"tag_name":"v1.2.0","name":"Release 1.2","body":"  - Fixed bug  ","published_at":"2026-12-10T10:00:00Z","html_url":"https://github.com/a/b/releases/tag/v1.2.0","draft":false,"prerelease":false,"assets":[]},
            {"tag_name":"v1.3.0-draft","name":"Draft","body":"wip","draft":true,"prerelease":false,"assets":[]},
            {"tag_name":"v1.1.0-rc1","name":"","body":"RC notes","published_at":"2026-12-01T10:00:00Z","html_url":"https://github.com/a/b/releases/tag/v1.1.0-rc1","draft":false,"prerelease":true,"assets":[]}
        ]"#;
        let entries = parse_changelog_json(sample, "TestApp").unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].tag_name, "v1.2.0");
        assert_eq!(entries[0].version, "1.2.0");
        assert_eq!(entries[0].title, "Release 1.2");
        assert_eq!(entries[0].body, "- Fixed bug");
        assert!(!entries[0].prerelease);
        assert_eq!(entries[1].tag_name, "v1.1.0-rc1");
        assert_eq!(entries[1].title, "TestApp v1.1.0-rc1");
        assert!(entries[1].prerelease);
    }
}
