<div align="center">
  <img src="crates/map-app/assets/icon.svg" alt="Foundations Map" width="72" height="72" />
  <h1>Foundations Map — X4: Foundations Live 2D &amp; 3D Galaxy Map</h1>
  <p>A fast, native second-monitor 2D galaxy map, live savegame viewer, trade profitability heat map, and GPU-accelerated 3D sector holotable with live 3D model previews for <strong>X4: Foundations</strong>.</p>
  <p>
    <a href="https://p-o-d.github.io/foundations-map/">Website</a> ·
    <a href="https://github.com/p-o-d/foundations-map/releases">Downloads</a> ·
    <a href="https://www.nexusmods.com/x4foundations/mods/2645">Nexus Mods</a> ·
    <a href="#features">Features</a> ·
    <a href="#installation">Installation</a> ·
    <a href="#controls">Controls</a> ·
    <a href="#building-from-source">Building</a>
  </p>
</div>

<p align="center">
  <img src="docs/screenshots/galaxy-map.png" alt="2D Galaxy Map with Sector Inspector open showing live faction ownership and connections" />
</p>

Foundations Map reads directly from your local **X4: Foundations** archives (`.cat`/`.dat`, all installed DLCs, Steam Workshop &amp; loose mods including `subst_*.cat` and XML diff patches) and live savegames (`.xml.gz` and uncompressed `.xml`)—giving you a standalone second-monitor tactical map that updates automatically whenever you save without modifying your game or triggering the `*modified*` tag.

## 3D Sector Holotable &amp; Live 3D Model Preview

Double-click any sector (or press `Enter`) to inspect it in a hardware-accelerated `wgpu` 3D holotable with adapter-checked 4× MSAA, Reversed-Z depth precision across 400+ km sectors, sculpted active/dormant jumpgates and twin-ring superhighways, and volumetric elevation drop-lines. Selecting any ship, station, wreck, or landmark opens a floating **3D Model Preview** card rendering native X4 `.xmf` geometry—complete with installed ship equipment modules, cockpit glass, and assembled multi-module stations—alongside live **Shield/Hull bars**, **Ship Cargo**, **Wreck Scrap yields**, and **profitability-graded Trade Offers**.

<p align="center">
  <img src="docs/screenshots/sector-3d.png" alt="3D Sector Holotable with floating 3D Model Preview card and live Hull, Shield, Cargo, and Trade Offers inspector" />
</p>

## Trade Profitability Heat Map &amp; Omni-Search

Press `/` or `Ctrl+F` to search sectors, station/ship ID codes, wares, and live offers. Searching any ware offers instant **Buy** and **Sell** 2D galaxy **Profitability Heat Maps**, grading every sector against the ware's min/average/max price band with inline price/delta badges, hover offer breakdowns, and a one-click `⇄ Buy` / `⇄ Sell` mode toggle.

<p align="center">
  <img src="docs/screenshots/trade-heatmap.png" alt="2D Trade Profitability Heat Map showing best Buy and Sell sectors across the galaxy" />
</p>

## Tactical Map Filters

Filter the entire galaxy in one keypress (`1`–`6`) by **Wharfs**, **Shipyards**, **Trade Stations**, **Resources**, or **Free Ships**, highlighting matching sectors and listing every hit on hover.

<p align="center">
  <img src="docs/screenshots/filter-view.png" alt="2D Galaxy Map with tactical map filters highlighting matching sectors across the universe" />
</p>

## Features

- **Full Mod &amp; Total Conversion Support** — Mod-aware VFS reads base `.cat`/`.dat` archives, official DLCs, Steam Workshop &amp; loose extensions, `subst_*.cat` base substitutions, and RFC 5261 XML `<diff>` patches in dependency order—automatically matching your savegame's active extension profile (including total conversions like **Star Wars Interworlds** and overhauls like **VRO**, with adaptive cluster packing for 250–400+ sector galaxies).
- **2D Galaxy Map** — Complete base, DLC, and modded sector hex layout with live faction ownership, active and dormant jumpgates, animated one-way superhighways, dynamic live gates, player location tracking, and entity count badges.
- **3D Sector Holotable** — Real-time `wgpu` rendering with adapter-checked 4× MSAA, Reversed-Z `Depth32Float` projection, baked deep-space skybox cubemap, sculpted 3D jumpgates &amp; superhighways, volumetric altitude stems, tactical 2D vector icons, and an interactive orientation compass.
- **Floating 3D Model Preview** — Renders selected ships (with installed weapons, turrets, engines, shields, dockareas, and cockpit glass), assembled multi-module stations (up to 400+ module mega-complexes via adaptive LOD and vertex welding), wrecks, and landmarks directly from X4 `.xmf` files. Includes orbit/zoom/reset, turntable play/pause, ratio-locked bottom-corner drag-resize, an enlarged view preset, and a Settings toggle.
- **Overhauled Trading &amp; 2D Profitability Heat Map** — Station and auxiliary resupply ship buy/sell offers (`BUYS` / `SELLS` + `SUP` supply tag) sorted by deal quality against each ware's min/avg/max price band, showing color-coded prices, signed `%` deltas, deal verdicts, and available stock/demand—paired with galaxy-wide Buy/Sell profitability heat maps from Omni-Search.
- **Live Integrity, Cargo &amp; Wreck Scrap Inspector** — Displays live **Shield** (MJ) and **Hull** (HP) bars for operational ships and stations, **Ship Cargo** bays with storage-class tags, `m³` fill bars, and estimated ware values, plus **Wreck Scrap** yields with `TOWABLE` (S/M tug) and `DISMANTLE` (L/XL/station compactor) badges.
- **Sub-Second Savegame Sync &amp; Zero-Idle-GPU Performance** — Parallel streaming parser handles 300+ MB compressed `.xml.gz` and uncompressed `.xml` saves in under a second and auto-reloads on quicksave/autosave (even while unfocused). Focus-gated idle animations, dirty-skip offscreen rendering, and bucketed VRAM targets keep background GPU usage near zero on a second monitor.
- **Multi-Language &amp; Cross-Platform Auto-Discovery** — Automatically detects your X4 install, saves, and Steam language across Linux &amp; Windows (Steam `libraryfolders.vdf` across drives, Proton `compatdata`, Flatpak/Snap Steam, Windows Registry Steam &amp; GOG, Heroic/Lutris, and OneDrive-redirected Documents), with live language switching and a guided manual folder picker fallback.

## Installation

### Pre-built Binaries

Download the latest binary for **Linux (`x86_64`)** or **Windows (`x86_64`)** from [GitHub Releases](https://github.com/p-o-d/foundations-map/releases) or [Nexus Mods](https://www.nexusmods.com/x4foundations/mods/2645).

On Linux, make the downloaded binary executable and run it:

```bash
chmod +x foundations-map-linux-x86_64
./foundations-map-linux-x86_64
```

### Configuration &amp; Overrides

Preferences and manual directory overrides are stored natively as JSON:

| Platform | Settings File |
| --- | --- |
| **Linux** | `$XDG_CONFIG_HOME/foundations-map/settings.json` (`~/.config/foundations-map/settings.json`) |
| **Windows** | `%APPDATA%\foundations-map\settings.json` |
| **macOS** | `~/Library/Application Support/foundations-map/settings.json` |

If your X4 installation or save directory is in a non-standard location, use the in-app **Settings → Directories** picker (or the first-run setup screen), or set environment variables:

```bash
X4_GAME_DIR="/path/to/X4 Foundations" X4_SAVE_DIR="/path/to/Egosoft/X4/<id>/save" ./foundations-map
```

## Controls

| Context | Input | Action |
| --- | --- | --- |
| **Global** | `Ctrl+F` or `/` | Open global omni-search (sectors, ships, stations, wares &amp; trade heat maps) |
| **Global** | `R` or `F5` | Reload latest savegame |
| **Global** | `F` or `0` | Fit view to galaxy / current 3D sector |
| **Global** | `+` / `=` and `-` | Zoom in / out |
| **Global** | `?` | Toggle keyboard shortcuts |
| **Global** | `Esc` | Close popovers / clear selection / exit trade heat map / return from 3D to 2D map |
| **2D Map** | `Left Drag` / `Scroll` | Pan &amp; zoom galaxy |
| **2D Map** | `Click` / `Double-Click` | Select sector / open 3D Sector Holotable |
| **2D Map** | `Enter` | Open selected sector in 3D |
| **2D Map** | `1`–`6` | Switch map filter (`Normal`, `Wharfs`, `Shipyards`, `Trade stations`, `Resources`, `Free ships`) |
| **3D Sector** | `Left Drag` | Orbit camera |
| **3D Sector** | `Right Drag`, `Middle Drag`, `WASD`, or `Arrows` | Pan across ecliptic plane |
| **3D Sector** | `Scroll` | Zoom camera |
| **3D Sector** | `T` | Snap to top-down tactical view |
| **3D Sector** | `Double-Click Gate` | Jump directly into destination sector |
| **3D Preview** | `Left Drag` / `Scroll` / `Double-Click` | Orbit / zoom / reset 3D model preview camera |
| **3D Preview** | `Corner Grip Drag` / `Double-Click Grip` | Ratio-locked drag-resize / reset preview size |

## Building from Source

Requires Rust stable (`edition = "2024"`). On Linux (Debian/Ubuntu), install the windowing and font development headers:

```bash
sudo apt-get install -y \
  libgtk-3-dev libxkbcommon-dev libwayland-dev libssl-dev \
  libudev-dev libfontconfig-dev pkg-config
```

Build and run:

```bash
cargo build --release --bin foundations-map
./target/release/foundations-map
```

Run the test suite:

```bash
cargo test --workspace
```

## Workspace Structure

- `crates/map-domain` — Pure domain model: universe graph, live world snapshot (hull/shield/cargo/wreck scrap, deal evaluation), translation resolver, resource aggregation, tactical filters, trade heat map computation, and view state.
- `crates/map-io` — Mod-aware X4 `.cat`/`.dat` VFS index (`subst_*`, `ext_*`, loose files), RFC 5261 XML diff patcher, XUMF v3 `.xmf` mesh parser &amp; multi-module model loader, parallel streaming savegame parser, file watcher, and cross-platform path discovery.
- `crates/map-app` — Desktop GUI (`eframe`/`egui` + `wgpu` 3D sector &amp; model preview renderers), custom WGSL shaders, tactical vector icons, settings persistence, and native folder picker.

## License

Foundations Map source code is released under the [MIT License](LICENSE).

Third-party bundled fonts:
- `crates/map-app/assets/font.ttf` (**DejaVu Sans Mono 2.37**) — [Bitstream Vera / DejaVu License](crates/map-app/assets/FONT_LICENSE.txt) (DejaVu additions are in the public domain).
- Default UI fonts bundled via `egui`/`epaint` (**Ubuntu Light** under UFL 1.0, **Hack** under MIT / Bitstream Vera, **Noto Emoji** under SIL OFL 1.1).
