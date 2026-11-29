#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod catalog;
mod installer;
mod release;
mod state;
mod ui;

use crate::catalog::{compare_versions, AppId};
use crate::installer::detect_app;
use crate::release::fetch_latest_release;
use crate::state::{load_state, save_state};
use crate::ui::LauncherApp;
use eframe::egui;
use std::cmp::Ordering;

fn print_help() {
    println!(
        "physim-launcher {}
Desktop launcher and updater for PolyChroms physics simulators (liquid-rust, rssim, rusted-physics, lightlab, particlelab)

USAGE:
    physim-launcher            Launch graphical launcher UI
    physim-launcher --check    Check installed versions vs latest releases and exit
    physim-launcher --version  Print launcher version
    physim-launcher --help     Show this help message",
        env!("CARGO_PKG_VERSION")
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
    let _ = save_state(&state);
    if has_error {
        1
    } else {
        0
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("physim-launcher {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a == "--check") {
        std::process::exit(run_cli_check());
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
