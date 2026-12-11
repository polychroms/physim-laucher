# Physim Launcher

Cross-platform desktop launcher and updater built with Rust and Tauri 2 for the PolyChroms physics simulators:

- **Liquid Rust** (`polychroms/liquid-rust`) — 2D/3D GPU SPH fluid simulator
- **Rusted Space Simulation (`rssim`)** (`polychroms/rusted-space-simulation`) — 2D/3D Vulkan continuum shock, penetration, and planetary collision simulator
- **Rusted Physics** (`polychroms/rusted-physics`) — 2D mechanics problem drawing, Free-Body Diagram studio, and headless simulation CLI
- **LightLab** (`polychroms/lightlab`) — 2D/3D scientific ray-optics, Sellmeier dispersion, and Mueller-Stokes polarization studio
- **ParticleLab** (`polychroms/particlelab`) — 3D quantum wavefunction, relativistic particle trap, Standard Model collider, and kinetic gas studio
- **TesserCalc** (`polychroms/tessercalc`) — 2D, 3D, and 4D graphical calculator studio with SO(4) rotation, regular 4-polytopes, and implicit surfaces
- **Textile Rust** (`polychroms/textile-rust`) — 3D XPBD cloth simulation studio with OpenGL 3.3 PBR rendering and Blender exports
- **ChimSim** (`polychroms/ChimSim`) — 2D chemistry equation & experiment calculator with periodic table, stoichiometry, and optional local Qwen2.5 GGUF assistant

## Supported Platforms

| OS | Architectures | Managed Apps |
|---|---|---|
| Linux | `x86_64`, `aarch64` | `liquid-rust`, `rusted-physics`, `lightlab`, `particlelab`, `tessercalc`, `textile-rust`, `chimsim` (`x86_64` + `aarch64`), `rssim` (`x86_64`) |
| Windows | `x86_64` | `liquid-rust`, `rssim`, `rusted-physics`, `lightlab`, `particlelab`, `tessercalc`, `textile-rust`, `chimsim` |
| macOS | `arm64`, `x86_64` | `liquid-rust`, `rusted-physics`, `lightlab`, `particlelab`, `tessercalc`, `textile-rust` (`x86_64` / Rosetta) |

## Build & Run

```bash
cargo test
cargo run --release
cargo run --release -- --check
```

## Build Linux AppImage

```bash
./packaging/build-appimage.sh
# Output: dist/Physim_Launcher-0.8.0-x86_64.AppImage
```
