#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod catalog;
mod installer;
mod release;
mod state;
mod ui;

use crate::catalog::{compare_versions, format_bytes, AppId};
use crate::installer::{
    apply_launcher_update, cleanup_old_self_binary, detect_app, is_running_appimage,
    resolve_self_target,
};
use crate::release::{
    download_and_verify, fetch_launcher_release, fetch_latest_release, LAUNCHER_VERSION,
};
use crate::state::{load_state, save_state};
use crate::ui::LauncherApp;
use eframe::egui;
use std::cmp::Ordering;
use std::sync::atomic::AtomicBool;

fn print_help() {
    println!(
        "physim-launcher {}
Desktop launcher and updater for PolyChroms physics & math studios (liquid-rust, rssim, rusted-physics, lightlab, particlelab, tessercalc, textile-rust)

USAGE:
    physim-launcher                Launch graphical launcher UI
    physim-launcher --check        Check installed versions vs latest releases and exit
    physim-launcher --self-update  Update physim-launcher itself from GitHub Releases
    physim-launcher --version      Print launcher version
    physim-launcher --help         Show this help message",
        LAUNCHER_VERSION
    );
}

fn run_cli_check() -> i32 {
    let mut state = load_state();
    let mut has_error = false;
    for id in AppId::ALL {
        let meta = id.meta();
        let installed = detect_app(meta, &mut state);
        let inst_str = installed
            .as_ref()
            .map(|i| format!("{} ({})", i.version, i.path.display()))
            .unwrap_or_else(|| "not installed".to_string());
        match fetch_latest_release(meta, false) {
            Ok(rel) => {
                let status = match &installed {
                    None => "available",
                    Some(i) if compare_versions(&rel.version, &i.version) == Ordering::Greater => {
                        "update available"
                    }
                    Some(_) => "up to date",
                };
                println!(
                    "{:<15} | installed: {:<48} | latest: {:<8} ({}) | {}",
                    meta.slug, inst_str, rel.version, rel.source_label, status
                );
            }
            Err(err) => {
                has_error = true;
                println!(
                    "{:<15} | installed: {:<48} | check failed: {}",
                    meta.slug, inst_str, err
                );
            }
        }
    }

    let self_path = resolve_self_target()
        .map(|(p, _)| p.display().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let self_inst = format!("{} ({})", LAUNCHER_VERSION, self_path);
    match fetch_launcher_release(is_running_appimage()) {
        Ok(rel) => {
            let status = if compare_versions(&rel.version, LAUNCHER_VERSION) == Ordering::Greater {
                "update available"
            } else {
                "up to date"
            };
            println!(
                "{:<15} | installed: {:<48} | latest: {:<8} ({}) | {}",
                "physim-launcher", self_inst, rel.version, rel.source_label, status
            );
        }
        Err(err) => {
            has_error = true;
            println!(
                "{:<15} | installed: {:<48} | check failed: {}",
                "physim-launcher", self_inst, err
            );
        }
    }

    let _ = save_state(&state);
    if has_error {
        1
    } else {
        0
    }
}

fn run_cli_self_update() -> i32 {
    println!("Checking GitHub for physim-launcher updates (current v{})...", LAUNCHER_VERSION);
    let rel = match fetch_launcher_release(is_running_appimage()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Check failed: {}", e);
            return 1;
        }
    };
    if compare_versions(&rel.version, LAUNCHER_VERSION) != Ordering::Greater {
        println!("physim-launcher is up to date (v{}).", LAUNCHER_VERSION);
        return 0;
    }
    println!(
        "Downloading {} ({})...",
        rel.asset_name,
        format_bytes(rel.asset_size)
    );
    let cancel = AtomicBool::new(false);
    let bytes = match download_and_verify(&rel, &cancel, |_, _| {}) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Download failed: {}", e);
            return 1;
        }
    };
    match apply_launcher_update(&rel, &bytes) {
        Ok(path) => {
            println!("Updated physim-launcher to v{} at {}", rel.version, path.display());
            0
        }
        Err(e) => {
            eprintln!("Update failed: {}", e);
            1
        }
    }
}

fn main() -> eframe::Result<()> {
    cleanup_old_self_binary();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("physim-launcher {}", LAUNCHER_VERSION);
        return Ok(());
    }
    if args.iter().any(|a| a == "--check") {
        std::process::exit(run_cli_check());
    }
    if args.iter().any(|a| a == "--self-update") {
        std::process::exit(run_cli_self_update());
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("physim-launcher")
        .with_title("Physim Launcher — Physics Simulator Suite")
        .with_inner_size([1080.0, 760.0])
        .with_min_inner_size([720.0, 480.0]);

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
        Box::new(|cc| Ok(Box::new(LauncherApp::new(cc)))),
    )
}
