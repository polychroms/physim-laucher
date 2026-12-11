use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AppId {
    LiquidRust,
    Rssim,
    RustedPhysics,
    LightLab,
    ParticleLab,
    TesserCalc,
    TextileRust,
    ChimSim,
}

impl AppId {
    pub const ALL: [AppId; 8] = [
        AppId::LiquidRust,
        AppId::Rssim,
        AppId::RustedPhysics,
        AppId::LightLab,
        AppId::ParticleLab,
        AppId::TesserCalc,
        AppId::TextileRust,
        AppId::ChimSim,
    ];

    pub fn slug(self) -> &'static str {
        self.meta().slug
    }

    pub fn meta(self) -> &'static AppMeta {
        match self {
            AppId::LiquidRust => &LIQUID_RUST_META,
            AppId::Rssim => &RSSIM_META,
            AppId::RustedPhysics => &RUSTED_PHYSICS_META,
            AppId::LightLab => &LIGHTLAB_META,
            AppId::ParticleLab => &PARTICLELAB_META,
            AppId::TesserCalc => &TESSERCALC_META,
            AppId::TextileRust => &TEXTILE_RUST_META,
            AppId::ChimSim => &CHIMSIM_META,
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
    pub discipline: &'static str,
    pub engine_label: &'static str,
    pub description: &'static str,
    pub bin_name: &'static str,
    pub win_exe_name: &'static str,
    pub appimage_prefixes: &'static [&'static str],
    pub github_repo: &'static str,
    pub github_url: &'static str,
    pub icon_png: &'static [u8],
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub icon_svg: Option<&'static [u8]>,
}

impl AppMeta {
    pub fn exe_name(&self) -> &'static str {
        if cfg!(windows) {
            self.win_exe_name
        } else {
            self.bin_name
        }
    }
}

static LIQUID_RUST_META: AppMeta = AppMeta {
    id: AppId::LiquidRust,
    index_label: "01",
    slug: "liquid-rust",
    title_prefix: "Liquid ",
    title_accent: "Rust",
    full_name: "Liquid Rust",
    accent_rgb: [56, 189, 248],
    tagline: "2D/3D GPU SPH fluid simulator",
    subtitle: "Surface meshing, PBR optics & MP4/PLY export",
    discipline: "FLUID DYNAMICS",
    engine_label: "PBF SPH · wgpu / OpenGL",
    description: "Real-time 2D and 3D Position-Based Fluids (PBF) SPH simulator with GPU compute shaders (wgpu), Marching-Cubes surface meshing, Beer-Lambert optics, interactive studio controls, and CLI MP4/PNG/OBJ/PLY export.",
    bin_name: "liquid-rust",
    win_exe_name: "liquid-rust.exe",
    appimage_prefixes: &[],
    github_repo: "polychroms/liquid-rust",
    github_url: "https://github.com/polychroms/liquid-rust",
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
    tagline: "2D/3D continuum shock & space hydrocode",
    subtitle: "Armor penetration, detonation & planetary impacts",
    discipline: "CONTINUUM SHOCK",
    engine_label: "Vulkan 1.2 · Mie-Gruneisen / JWL",
    description: "2D/3D Vulkan 1.2 SPIR-V and Rayon CPU continuum elasto-plastic shock, shaped-charge armor penetration, JWL reactive detonation, and self-gravitating planetary collision simulator with 34 calibrated materials and Blueprint CAD.",
    bin_name: "rssim",
    win_exe_name: "rssim.exe",
    appimage_prefixes: &["Rusted_Space_Simulation-"],
    github_repo: "polychroms/rusted-space-simulation",
    github_url: "https://github.com/polychroms/rusted-space-simulation",
    icon_png: include_bytes!("../assets/rssim.png"),
    icon_svg: Some(include_bytes!("../assets/rssim.svg")),
};

static RUSTED_PHYSICS_META: AppMeta = AppMeta {
    id: AppId::RustedPhysics,
    index_label: "03",
    slug: "rusted-physics",
    title_prefix: "Rusted ",
    title_accent: "Physics",
    full_name: "Rusted Physics",
    accent_rgb: [52, 211, 153],
    tagline: "2D mechanics & free-body diagram studio",
    subtitle: "Pulleys, springs, cables, inclined planes & CLI",
    discipline: "CLASSICAL MECHANICS",
    engine_label: "f64 XPBD · 16 Presets",
    description: "Modern 2D mechanics problem drawing, Free-Body Diagram studio, and headless simulation CLI in Rust (f64 sub-stepped XPBD) with 16 school physics presets, interactive telemetry, and textbook SVG/CSV export.",
    bin_name: "rusted-physics",
    win_exe_name: "rusted-physics.exe",
    appimage_prefixes: &["Rusted_Physics-", "Plane-"],
    github_repo: "polychroms/rusted-physics",
    github_url: "https://github.com/polychroms/rusted-physics",
    icon_png: include_bytes!("../assets/rusted-physics.png"),
    icon_svg: Some(include_bytes!("../assets/rusted-physics.svg")),
};

static LIGHTLAB_META: AppMeta = AppMeta {
    id: AppId::LightLab,
    index_label: "04",
    slug: "lightlab",
    title_prefix: "Light",
    title_accent: "Lab",
    full_name: "LightLab",
    accent_rgb: [167, 139, 250],
    tagline: "2D/3D scientific ray-optics & polarization studio",
    subtitle: "Sellmeier dispersion, Mueller-Stokes & ABCD solver",
    discipline: "OPTICS & PHOTONICS",
    engine_label: "Sellmeier / Mueller-Stokes · f64",
    description: "Precision 2D/3D scientific optics studio and headless CLI with exact Sellmeier dispersion, conic and aspheric ray tracing, 4x4 Mueller-Stokes polarization, ABCD paraxial solver, lens optimizer, and SVG/PNG export.",
    bin_name: "lightlab",
    win_exe_name: "lightlab.exe",
    appimage_prefixes: &["LightLab-"],
    github_repo: "polychroms/lightlab",
    github_url: "https://github.com/polychroms/lightlab",
    icon_png: include_bytes!("../assets/lightlab.png"),
    icon_svg: Some(include_bytes!("../assets/lightlab.svg")),
};

static PARTICLELAB_META: AppMeta = AppMeta {
    id: AppId::ParticleLab,
    index_label: "05",
    slug: "particlelab",
    title_prefix: "Particle",
    title_accent: "Lab",
    full_name: "ParticleLab",
    accent_rgb: [244, 114, 182],
    tagline: "3D quantum, trap, collider & kinetic gas studio",
    subtitle: "Wavefunctions, Boris traps, Standard Model & CLI",
    discipline: "QUANTUM & COLLIDER",
    engine_label: "Crank-Nicolson / Boris / PDG",
    description: "3D Quantum Wavefunction, Crank-Nicolson barrier tunneling, relativistic Boris particle traps, Standard Model collider events, and 3D kinetic gas studio in Rust with volumetric/ray-sphere rendering and headless CLI.",
    bin_name: "particlelab",
    win_exe_name: "particlelab.exe",
    appimage_prefixes: &["ParticleLab-"],
    github_repo: "polychroms/particlelab",
    github_url: "https://github.com/polychroms/particlelab",
    icon_png: include_bytes!("../assets/particlelab.png"),
    icon_svg: Some(include_bytes!("../assets/particlelab.svg")),
};

static TESSERCALC_META: AppMeta = AppMeta {
    id: AppId::TesserCalc,
    index_label: "06",
    slug: "tessercalc",
    title_prefix: "Tesser",
    title_accent: "Calc",
    full_name: "TesserCalc",
    accent_rgb: [129, 140, 248],
    tagline: "2D, 3D & 4D graphical calculator studio",
    subtitle: "SO(4) hyperspace, regular 4-polytopes & implicit surfaces",
    discipline: "4D GEOMETRY & CALCULUS",
    engine_label: "SO(4) / Marching Tetrahedra · f64",
    description: "2D, 3D, and 4D graphical calculator studio in Rust with 6-plane SO(4) rotation, regular 4-polytopes (Tesseract, 16-Cell, 24-Cell, 5-Cell), 4D w-slices, Kuhn Marching Tetrahedra isosurfaces, live calculus analysis, and 34 presets.",
    bin_name: "tessercalc",
    win_exe_name: "tessercalc.exe",
    appimage_prefixes: &["TesserCalc-"],
    github_repo: "polychroms/tessercalc",
    github_url: "https://github.com/polychroms/tessercalc",
    icon_png: include_bytes!("../assets/tessercalc.png"),
    icon_svg: Some(include_bytes!("../assets/tessercalc.svg")),
};

static TEXTILE_RUST_META: AppMeta = AppMeta {
    id: AppId::TextileRust,
    index_label: "07",
    slug: "textile-rust",
    title_prefix: "Textile ",
    title_accent: "Rust",
    full_name: "Textile Rust",
    accent_rgb: [20, 184, 166],
    tagline: "3D XPBD cloth simulation studio",
    subtitle: "OpenGL 3.3 PBR rendering, wind & Blender exports",
    discipline: "SOFT BODY & CLOTH",
    engine_label: "XPBD / OpenGL 3.3 PBR · GLB",
    description: "Real-time 3D Extended Position-Based Dynamics (XPBD) cloth simulation studio in Rust with silk/leather/chainmail presets, aerodynamic wind, rigid-body collision, OpenGL 3.3 PBR rendering, and Blender/GLB export CLI.",
    bin_name: "textile-rust",
    win_exe_name: "textile-rust.exe",
    appimage_prefixes: &["Textile_Rust-"],
    github_repo: "polychroms/textile-rust",
    github_url: "https://github.com/polychroms/textile-rust",
    icon_png: include_bytes!("../assets/textile-rust.png"),
    icon_svg: Some(include_bytes!("../assets/textile-rust.svg")),
};

static CHIMSIM_META: AppMeta = AppMeta {
    id: AppId::ChimSim,
    index_label: "08",
    slug: "chimsim",
    title_prefix: "Chim",
    title_accent: "Sim",
    full_name: "ChimSim",
    accent_rgb: [59, 130, 246],
    tagline: "2D chemistry equation & experiment calculator",
    subtitle: "Equation balancer, periodic table & stoichiometry",
    discipline: "COMPUTATIONAL CHEMISTRY",
    engine_label: "Checked-Rational · 118 Elements · Qwen2.5",
    description: "Pure-Rust 2D chemistry equation and experiment calculator with checked-rational formula balancing, Mix Reactants and Custom Equation workflows, Hess's law enthalpy/entropy calculations, interactive 118-element Periodic Table, 1,220 substances, and optional in-process Qwen2.5-0.5B GGUF assistant.",
    bin_name: "chimsim",
    win_exe_name: "chimsim.exe",
    appimage_prefixes: &["ChimSim-"],
    github_repo: "polychroms/ChimSim",
    github_url: "https://github.com/polychroms/ChimSim",
    icon_png: include_bytes!("../assets/chimsim.png"),
    icon_svg: Some(include_bytes!("../assets/chimsim.svg")),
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
