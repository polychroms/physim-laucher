mod catalog;
mod installer;
mod release;
mod state;
mod tui;

use crate::catalog::{compare_versions, format_bytes, AppId};
use crate::installer::{
    apply_launcher_cli_update, cleanup_old_self_binary, detect_app, resolve_self_target,
};
use crate::release::{
    download_and_verify, fetch_launcher_cli_release, fetch_latest_release_with_variant,
    LAUNCHER_VERSION,
};
use crate::state::{load_state, save_state};
use std::cmp::Ordering;
use std::io::IsTerminal;
use std::sync::atomic::AtomicBool;

fn print_help() {
    println!(
        "physim-launcher-cli {}
Interactive terminal launcher and updater for PolyChroms physics, math & chemistry studios
(liquid-rust, rssim, rusted-physics, lightlab, particlelab, tessercalc, textile-rust, chimsim)

USAGE:
    physim-launcher-cli                Launch interactive TUI dashboard
    physim-launcher-cli --check        Check installed versions vs latest releases and exit
    physim-launcher-cli --self-update  Update physim-launcher-cli from GitHub Releases
    physim-launcher-cli --version      Print launcher version
    physim-launcher-cli --help         Show this help message",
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
        match fetch_latest_release_with_variant(meta, false, state.settings.chimsim_variant) {
            Ok(rel) => {
                let status = match &installed {
                    None => "available",
                    Some(i) if compare_versions(&rel.version, &i.version) == Ordering::Greater => {
                        "update available"
                    }
                    Some(_) => "up to date",
                };
                println!(
                    "{:<19} | installed: {:<44} | latest: {:<8} ({}) | {}",
                    meta.slug, inst_str, rel.version, rel.source_label, status
                );
            }
            Err(err) => {
                has_error = true;
                println!(
                    "{:<19} | installed: {:<44} | check failed: {}",
                    meta.slug, inst_str, err
                );
            }
        }
    }

    let self_path = resolve_self_target()
        .map(|(p, _)| p.display().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let self_inst = format!("{} ({})", LAUNCHER_VERSION, self_path);
    match fetch_launcher_cli_release() {
        Ok(rel) => {
            let status = if compare_versions(&rel.version, LAUNCHER_VERSION) == Ordering::Greater {
                "update available"
            } else {
                "up to date"
            };
            println!(
                "{:<19} | installed: {:<44} | latest: {:<8} ({}) | {}",
                "physim-launcher-cli", self_inst, rel.version, rel.source_label, status
            );
        }
        Err(err) => {
            has_error = true;
            println!(
                "{:<19} | installed: {:<44} | check failed: {}",
                "physim-launcher-cli", self_inst, err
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
    println!(
        "Checking GitHub for physim-launcher-cli updates (current v{})...",
        LAUNCHER_VERSION
    );
    let rel = match fetch_launcher_cli_release() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Check failed: {}", e);
            return 1;
        }
    };
    if compare_versions(&rel.version, LAUNCHER_VERSION) != Ordering::Greater {
        println!(
            "physim-launcher-cli is up to date (v{}).",
            LAUNCHER_VERSION
        );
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
    match apply_launcher_cli_update(&rel, &bytes) {
        Ok(path) => {
            println!(
                "Updated physim-launcher-cli to v{} at {}",
                rel.version,
                path.display()
            );
            0
        }
        Err(e) => {
            eprintln!("Update failed: {}", e);
            1
        }
    }
}

fn main() {
    cleanup_old_self_binary();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("physim-launcher-cli {}", LAUNCHER_VERSION);
        return;
    }
    if args.iter().any(|a| a == "--check") {
        std::process::exit(run_cli_check());
    }
    if args.iter().any(|a| a == "--self-update") {
        std::process::exit(run_cli_self_update());
    }

    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        eprintln!(
            "physim-launcher-cli requires an interactive terminal for the TUI.\nRun with --check, --self-update, or --help in non-interactive shells."
        );
        std::process::exit(2);
    }

    if let Err(err) = tui::run() {
        eprintln!("TUI error: {}", err);
        std::process::exit(1);
    }
}
