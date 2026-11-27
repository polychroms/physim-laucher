use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AppId {
    LiquidRust,
    Rssim,
}

impl AppId {
    pub const ALL: [AppId; 2] = [AppId::LiquidRust, AppId::Rssim];

    pub fn slug(self) -> &'static str {
        match self {
            AppId::LiquidRust => "liquid-rust",
            AppId::Rssim => "rssim",
        }
    }

    pub fn meta(self) -> &'static AppMeta {
        match self {
            AppId::LiquidRust => &LIQUID_RUST_META,
            AppId::Rssim => &RSSIM_META,
        }
    }
}

pub struct AppMeta {
    pub id: AppId,
    pub index_label: &'static str,
    pub slug: &'static str,
    pub title_prefix: &'static str,
    pub title_accent: &'static str,
    pub full_name: &'static str,
    pub accent_rgb: [u8; 3],
    pub tagline: &'static str,
    pub subtitle: &'static str,
    pub engine_label: &'static str,
    pub description: &'static str,
    pub bin_name: &'static str,
    pub github_repo: &'static str,
    pub gitlab_project: &'static str,
    pub github_url: &'static str,
    pub gitlab_url: &'static str,
    pub icon_png: &'static [u8],
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub icon_svg: Option<&'static [u8]>,
}

impl AppMeta {
    pub fn exe_name(&self) -> &'static str {
        if cfg!(windows) {
            match self.id {
                AppId::LiquidRust => "liquid-rust.exe",
                AppId::Rssim => "rssim.exe",
            }
        } else {
            self.bin_name
        }
    }
}

static LIQUID_RUST_META: AppMeta = AppMeta {
    id: AppId::LiquidRust,
    index_label: "01",
    slug: "liquid-rust",
    title_prefix: "Liquid",
    title_accent: "Rust",
    full_name: "LiquidRust",
    accent_rgb: [56, 189, 248],
    tagline: "2D/3D GPU SPH fluid simulator",
    subtitle: "Surface meshing, PBR optics & MP4/PLY export",
    engine_label: "PBF SPH · wgpu / OpenGL",
    description: "Real-time 2D and 3D Position-Based Fluids (PBF) SPH simulator with GPU compute shaders (wgpu), Marching-Cubes surface meshing, Beer-Lambert optics, interactive studio controls, and CLI MP4/PNG/OBJ/PLY export.",
    bin_name: "liquid-rust",
    github_repo: "polychroms/liquid-rust",
    gitlab_project: "polychroms%2Fliquid-rust",
    github_url: "https://github.com/polychroms/liquid-rust",
    gitlab_url: "https://gitlab.com/polychroms/liquid-rust",
    icon_png: include_bytes!("../assets/liquid-rust.png"),
    icon_svg: None,
};

static RSSIM_META: AppMeta = AppMeta {
    id: AppId::Rssim,
    index_label: "02",
    slug: "rssim",
    title_prefix: "Rusted Space ",
    title_accent: "Simulation",
    full_name: "Rusted Space Simulation",
    accent_rgb: [249, 115, 22],
    tagline: "2D continuum shock & space hydrocode",
    subtitle: "Armor penetration, detonation & planetary impacts",
    engine_label: "Continuum · Vulkan 1.2 / Rayon",
    description: "2D Vulkan 1.2 SPIR-V and Rayon CPU continuum elasto-plastic shock, shaped-charge armor penetration, JWL reactive detonation, and self-gravitating planetary collision simulator with 34 calibrated materials and Blueprint CAD.",
    bin_name: "rssim",
    github_repo: "polychroms/rusted-space-simulation",
    gitlab_project: "polychroms%2Frssim",
    github_url: "https://github.com/polychroms/rusted-space-simulation",
    gitlab_url: "https://gitlab.com/polychroms/rssim",
    icon_png: include_bytes!("../assets/rssim.png"),
    icon_svg: Some(include_bytes!("../assets/rssim.svg")),
};

pub fn normalize_version(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_string()
}

pub fn parse_semver(ver: &str) -> Option<(u32, u32, u32)> {
    let trimmed = ver.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

pub fn compare_versions(a: &str, b: &str) -> Ordering {
    match (parse_semver(a), parse_semver(b)) {
        (Some(va), Some(vb)) => va.cmp(&vb),
        _ => normalize_version(a).cmp(&normalize_version(b)),
    }
}

pub fn format_release_date(iso: &str) -> String {
    let date_part = iso.split('T').next().unwrap_or("").trim();
    let mut parts = date_part.split('-');
    let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else {
        return String::new();
    };
    let Ok(month) = m.parse::<usize>() else {
        return date_part.to_string();
    };
    let Ok(day) = d.parse::<u32>() else {
        return date_part.to_string();
    };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if (1..=12).contains(&month) {
        format!("{} {}, {}", MONTHS[month - 1], day, y)
    } else {
        date_part.to_string()
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_relative_age(now_secs: u64, then_secs: u64) -> String {
    let diff = now_secs.saturating_sub(then_secs);
    if diff < 60 {
        "JUST NOW".to_string()
    } else if diff < 3600 {
        format!("{} MIN AGO", diff / 60)
    } else if diff < 86_400 {
        format!("{} HR AGO", diff / 3600)
    } else {
        format!("{} D AGO", diff / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_two_digit_minor() {
        assert_eq!(compare_versions("v0.10.0", "0.2.0"), Ordering::Greater);
        assert_eq!(compare_versions("1.0.1", "v1.0.1"), Ordering::Equal);
        assert_eq!(compare_versions("0.4.1", "1.0.1"), Ordering::Less);
    }

    #[test]
    fn date_formatting_parses_iso_timestamp() {
        assert_eq!(format_release_date("2026-11-25T21:07:09Z"), "Nov 25, 2026");
        assert_eq!(format_release_date(""), "");
    }
}
