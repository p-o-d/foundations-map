<div align="center">
  <img src="crates/map-app/assets/icon.svg" alt="Foundations Map" width="72" height="72" />
  <h1>Foundations Map</h1>
  <p>A standalone second-monitor 2D galaxy map and 3D sector viewer for <strong>X4: Foundations</strong>.</p>
  <p>
    <a href="https://p-o-d.github.io/foundations-map/">Website</a> ·
    <a href="https://github.com/p-o-d/foundations-map/releases">Downloads</a> ·
    <a href="https://www.nexusmods.com/x4foundations/mods/2645">Nexus Mods</a> ·
    <a href="https://steamcommunity.com/sharedfiles/filedetails/?id=3849632530">Steam Guide</a> ·
    <a href="#installation">Installation</a> ·
    <a href="#controls">Controls</a> ·
    <a href="#building-from-source">Building</a>
  </p>
</div>

<p align="center">
  <img src="docs/screenshots/galaxy-map.png" alt="2D Galaxy Map with Argon Prime selected in the Sector Inspector" />
</p>

Foundations Map reads directly from your local **X4: Foundations** game archives and savegames, giving you a fast external map that refreshes automatically whenever you save. Because it only reads files on disk, it never modifies your game or triggers the `*modified*` tag.

The 2D galaxy map shows live faction ownership, active and dormant jumpgates, animated one-way superhighways, your current location, and sector station/ship counts. Click any sector to inspect its connections, resources, stations, and ships.

## 3D Sector View &amp; Live Model Preview

Double-click a sector (or press `Enter`) to open it in 3D with jumpgates, superhighways, vertical elevation lines, and an orientation compass. Select any ship, station, or wreck to inspect:

- **Live Shield &amp; Hull bars** for ships and stations
- **Ship Cargo** bays with storage class, volume fill, and estimated value
- **Wreck Scrap** yields, labeled `TOWABLE` (S/M tug) or `DISMANTLE` (L/XL/station compactor)
- **Station &amp; Resupplier Trade Offers**, sorted by profitability against each ware's market price range with live stock/demand counts
- **3D Model Preview**, rendered directly from your X4 assets—including installed ship equipment and assembled multi-module stations—with orbit, zoom, turntable toggle, and ratio-locked corner resizing

<p align="center">
  <img src="docs/screenshots/sector-3d.png" alt="3D Sector View in Argon Prime with Argon Shipyard 3D preview, Shield and Hull bars, and graded Trade Offers" />
</p>

## Trade Heat Map &amp; Omni-Search

Press `/` or `Ctrl+F` to jump straight to any sector, ship/station ID code, or ware. Searching a ware lets you color the entire galaxy as a **Buy** or **Sell** profitability heat map, showing the best deals at a glance with a one-click `⇄ Buy` / `⇄ Sell` switch.

<p align="center">
  <img src="docs/screenshots/trade-heatmap.png" alt="2D Trade Profitability Heat Map showing Energy Cells deals across the galaxy" />
</p>

## Quick Filters

Press `1`–`6` to highlight every **Wharf**, **Shipyard**, **Trade Station**, **Resource** sector, or **Free Ship** across the universe, with a hover list of every match.

<p align="center">
  <img src="docs/screenshots/filter-view.png" alt="2D Galaxy Map filtered to show all Shipyards across the universe" />
</p>

## Also Included

- **Mod &amp; Total Conversion Support** — Loads official DLCs, Steam Workshop and loose mods (including `subst_*.cat` overrides and XML diffs) matching your save's active extensions. Works with large modded universes like **Star Wars Interworlds** and **VRO**.
- **Live Save Sync** — Reads both compressed (`.xml.gz`) and uncompressed (`.xml`) saves in parallel and refreshes automatically whenever you quicksave or autosave, with minimal GPU usage while idle on a second monitor.
- **Auto-Detection &amp; Game Languages** — Finds Steam (across multiple libraries, Proton, Flatpak/Snap), GOG, and Heroic/Lutris installs automatically, reads your X4 language out of the box (switchable in **Settings**), and provides a folder picker for custom setups.

## Installation

Download the latest **Windows (`x86_64`)** or **Linux (`x86_64`)** binary from [GitHub Releases](https://github.com/p-o-d/foundations-map/releases) or [Nexus Mods](https://www.nexusmods.com/x4foundations/mods/2645). Do not place it inside X4's `extensions` folder—it runs as a standalone desktop app.

On Linux:

```bash
chmod +x foundations-map-linux-x86_64
./foundations-map-linux-x86_64
```

### Settings &amp; Custom Paths

Preferences and manual directory overrides are saved to:

| Platform | Settings File |
| --- | --- |
| **Linux** | `$XDG_CONFIG_HOME/foundations-map/settings.json` (`~/.config/foundations-map/settings.json`) |
| **Windows** | `%APPDATA%\foundations-map\settings.json` |
| **macOS** | `~/Library/Application Support/foundations-map/settings.json` |

For non-standard installs, use the first-run setup screen, **Settings → Directories**, or environment variables:

```bash
X4_GAME_DIR="/path/to/X4 Foundations" X4_SAVE_DIR="/path/to/Egosoft/X4/<id>/save" ./foundations-map
```

## Controls

| Context | Input | Action |
| --- | --- | --- |
| **Global** | `Ctrl+F` or `/` | Open search (sectors, ships, stations, IDs, wares &amp; trade heat maps) |
| **Global** | `R` or `F5` | Reload latest savegame |
| **Global** | `F` or `0` | Fit galaxy or current 3D sector in view |
| **Global** | `+` / `-` | Zoom in / out |
| **Global** | `?` | Toggle keyboard shortcuts |
| **Global** | `Esc` | Close popovers, clear selection, exit trade heat map, or leave 3D view |
| **2D Map** | `Left Drag` / `Scroll` | Pan &amp; zoom |
| **2D Map** | `Click` / `Double-Click` | Select sector / open 3D sector view |
| **2D Map** | `Enter` | Open selected sector in 3D |
| **2D Map** | `1`–`6` | Switch filter (`Normal`, `Wharfs`, `Shipyards`, `Trade`, `Resources`, `Free Ships`) |
| **3D Sector** | `Left Drag` | Orbit camera |
| **3D Sector** | `Right Drag`, `Middle Drag`, `WASD`, or `Arrows` | Pan across sector plane |
| **3D Sector** | `Scroll` | Zoom camera |
| **3D Sector** | `T` | Snap to top-down view |
| **3D Sector** | `Double-Click Gate` | Jump into destination sector |
| **3D Preview** | `Left Drag` / `Scroll` / `Double-Click` | Orbit / zoom / reset preview camera |
| **3D Preview** | `Bottom Corner Drag` / `Double-Click Grip` | Resize preview (keeps aspect ratio) / reset size |

## Building from Source

Requires Rust stable (`edition = "2024"`). On Debian/Ubuntu, install the GUI and font development headers first:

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

Run tests:

```bash
cargo test --workspace
```

## Workspace Structure

- `crates/map-domain` — Universe graph, live save snapshot, trade evaluation, filters, heat map logic, and view state.
- `crates/map-io` — Mod-aware `.cat`/`.dat` VFS reader, XML diff patcher, `.xmf` 3D model loader, parallel savegame parser, file watcher, and path discovery.
- `crates/map-app` — Desktop GUI (`eframe`/`egui` + `wgpu` 3D sector and model preview renderers), WGSL shaders, vector icons, and settings persistence.

## License

Released under the [MIT License](LICENSE).

Bundled third-party fonts:
- `crates/map-app/assets/font.ttf` (**DejaVu Sans Mono 2.37**) — [Bitstream Vera / DejaVu License](crates/map-app/assets/FONT_LICENSE.txt).
- Default UI fonts via `egui`/`epaint` (**Ubuntu Light** under UFL 1.0, **Hack** under MIT / Bitstream Vera, **Noto Emoji** under SIL OFL 1.1).
