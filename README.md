# Physim Launcher

Cross-platform native Rust (`eframe`/`egui`) launcher and updater for the PolyChroms physics simulators:

- **LiquidRust** (`polychroms/liquid-rust`) — 2D/3D GPU SPH fluid simulator (supports default 3D mode and `--2d` planar mode)
- **Rusted Space Simulation (`rssim`)** (`polychroms/rusted-space-simulation`) — 2D Vulkan continuum shock, penetration, and planetary collision simulator
- **Rusted Physics** (`polychroms/rusted-physics`) — 2D mechanics problem drawing, Free-Body Diagram studio, and headless simulation CLI
- **LightLab** (`polychroms/lightlab`) — 2D scientific ray-optics, Sellmeier dispersion, and Mueller-Stokes polarization studio

## Supported Platforms

| OS | Architectures | Managed Apps |
|---|---|---|
| Linux | `x86_64`, `aarch64` | `liquid-rust` (`x86_64`, `aarch64`), `rssim` (`x86_64`), `rusted-physics` (`x86_64`, `aarch64`), `lightlab` (`x86_64`, `aarch64`) |
| Windows | `x86_64` | `liquid-rust`, `rssim`, `rusted-physics`, `lightlab` |
| macOS | `arm64`, `x86_64` | `liquid-rust`, `rusted-physics`, `lightlab` (`rssim` currently Linux/Windows only) |

## Build & Run

```bash
cargo test
cargo run --release
cargo run --release -- --check
```

## Build Linux AppImage

```bash
./packaging/build-appimage.sh
# Output: dist/Physim_Launcher-0.2.0-x86_64.AppImage
```
