# RenkuDeskbar

Modern **Rust + GPUI (`gpui.rs`)** Deskbar rewrite for **RenkuOS** — combining **Concept B**'s translucent frosted full-width & vertical Deskbar across **all 6 native RenkuOS screen positions**, ordered **Pinned Apps**, **Concept C live roll-over window preview popovers**, a scrollable **RenkuOS App & Position Menu**, a **native Haiku `BShelf` replicant tray (`"Status"`)** hosting real Deskbar add-ons (`ProcessController`, `desklink`, `NetworkStatus`, `PowerStatus`, `RenkuShellTray`, third-party replicants), and full **`BDeskbar` (`application/x-vnd.Be-TSKB`) IPC compatibility**.

---

## Screenshots

| Concept B Light Mode (Bottom Bar + Pinned Apps + Live Tray) | Concept B Dark Mode + Concept C Roll-Over Window Preview |
| :---: | :---: |
| ![RenkuDeskbar Bottom Light](docs/screenshots/deskbar-bottom-light.png) | ![RenkuDeskbar Dark Preview](docs/screenshots/deskbar-dark-preview.png) |

| Vertical Top-Right Rail + Sideways Live Window Preview | 6-Position Switcher & Toggles (French `fr_FR`) |
| :---: | :---: |
| ![RenkuDeskbar Right-Top Preview](docs/screenshots/deskbar-right-top-preview.png) | ![RenkuDeskbar Position Menu French](docs/screenshots/deskbar-position-menu-fr.png) |

---

## What It Does

- **All 6 Native RenkuOS Screen Positions (No Dock)**:
  - Full-width translucent horizontal bar (`44px`) on **Bottom** (`B_DESKBAR_BOTTOM`) and **Top** (`B_DESKBAR_TOP`).
  - Snug, auto-sized vertical rail (`188px`) on **Top Right** (`B_DESKBAR_RIGHT_TOP`), **Top Left** (`B_DESKBAR_LEFT_TOP`), **Bottom Right** (`B_DESKBAR_RIGHT_BOTTOM`), and **Bottom Left** (`B_DESKBAR_LEFT_BOTTOM`).
  - Switch live between all 6 positions from the **RenkuOS → Position** tab with zero restart; stays visible across all workspaces (`B_ALL_WORKSPACES`).
- **Pinned Apps & Running App Switcher**:
  - Ordered quick-launch pins persisted atomically (`0600`) to `/boot/home/config/settings/RenkuDeskbar/pinned.json`.
  - **Drag-to-reorder** pins directly on the bar, **drag-and-drop apps from Tracker** (`B_SIMPLE_DATA`) to pin, right-click any icon to **Open / New Window / Pin / Unpin / Move Earlier / Move Later / Quit**, or click **Pin / Unpin** directly inside the RenkuOS Applications menu.
  - Native HVIF app icons (`BNodeInfo::GetTrackerIcon`), steel-blue (`#336698`) running indicators, Haiku Gold (`#FFCB00`) active-window accents, and a clean hairline divider before unpinned running apps.
- **Concept C Live Roll-Over Window Preview Popover**:
  - Rolling the cursor over any running pinned or unpinned app icon opens a pre-warmed reusable floating GPUI popover anchored perpendicular to the active Deskbar edge (above Bottom, below Top, left of Right rails, right of Left rails).
  - Displays live scaled window thumbnails (`BPrivate::get_window_preview`), Haiku Gold active-window title bars, per-window hover close (`×`), click-to-focus across workspaces, and **New Window · Pin / Unpin** quick actions — with **0.0% idle CPU** when hidden.
- **Native RenkuOS Menu & Unified Shell Integration**:
  - **RenkuOS Leaf Menu**: Scrollable **Applications** and **Preferences** lists with native HVIF icons and one-click pinning, **6-Position** visual diagram switcher, **Always on top** & **Window previews** toggles, plus **Restart** and **Shut Down**.
  - **Native Haiku Replicant Tray & Clock**: Hosts real Haiku Deskbar replicants (`"Status"` `BView` + `BShelf`) loaded from `/boot/home/config/settings/deskbar/replicants` — supporting `ProcessController`, `desklink`, `NetworkStatus`, `PowerStatus`, `RenkuShellTray` (Control Center + Notification Center), and any third-party `BDeskbar::AddItem` replicant across Light/Dark themes and single-row horizontal or multi-row wrapped vertical layouts — alongside Spotlight, Mission Control, and localized **Clock / Date** (`en`, `fr`, `de`, `es`, `ja`).
- **Safe Side-by-Side Preview & `BDeskbar` IPC Compatibility**:
  - Defaults to `--preview` (`application/x-vnd.RenkuOS-Deskbar`) whenever legacy `Deskbar` is already running so you can test safely without interrupting your desktop.
  - Pass `--replace` to claim `application/x-vnd.Be-TSKB` and answer native `BDeskbar` messages (`Frame()`, `Location()`, `SetLocation()`, `IsExpanded()`, `Expand()`, `AlwaysOnTop()`, `AutoRaise()`, `AutoHide()`, and tray item IPC).

---

## Quick Start on RenkuOS

### 1. Install the `.hpkg`

Copy `renku_deskbar-0.1.0-1-x86_64.hpkg` to `/boot/system/packages/` (or `/boot/home/config/packages/`).

### 2. Launch in Safe Preview Mode (or Replace Legacy Deskbar)

```sh
renku-deskbar --preview                              # Safe side-by-side preview (default if Deskbar is running)
renku-deskbar --replace                              # Run as system BDeskbar (application/x-vnd.Be-TSKB)
```

### 3. CLI Options

```sh
renku-deskbar --preview --position bottom            # bottom | top | right-top | left-top | right-bottom | left-bottom
renku-deskbar --preview --appearance dark            # light | dark (follows system Light/Dark by default)
renku-deskbar --preview --locale fr                  # en | fr | de | es | ja
renku-deskbar --preview --open-preview WebPositive   # Open live Concept C preview popover for an app ("any" for first)
renku-deskbar --preview --open-menu                  # Open RenkuOS Applications menu on startup
renku-deskbar --preview --open-menu=position         # Open the 6-Position visual switcher tab on startup
```

---

## Developer Guide

### Architecture

- `src/position.rs` (`#![forbid(unsafe_code)]`): Exact geometry solver for all 6 native `deskbar_location` positions (`HORIZONTAL_BAR_HEIGHT = 44px`, snug dynamic vertical rail heights), perpendicular popover anchoring clamped strictly to screen bounds, and `0600`/`O_NOFOLLOW` atomic settings persistence.
- `src/pinned.rs` (`#![forbid(unsafe_code)]`): Ordered pinned-app store, atomic JSON persistence, drag-to-reorder indexing, system daemon filtering, and live `BRoster` merge into pinned slots + unpinned running app pills.
- `src/preview.rs` (`#![forbid(unsafe_code)]`): Concept C roll-over hover state machine (140 ms open debounce, 0 ms instant switch between adjacent running icons, 240 ms gap-crossing close grace), multi-window popover sizing, and UTF-8-safe ellipsis title truncation.
- `src/menu.rs` (`#![forbid(unsafe_code)]`): Native Applications & Preferences directory scanner (`/boot/system/data/deskbar/menu/`, `/boot/home/config/settings/deskbar/menu/`).
- `src/icons.rs` (`#![forbid(unsafe_code)]`): 4×4 supersampled antialiased vector icons (4-color RenkuOS Leaf, Spotlight, Mission Control, 4-bar RSSI Wi-Fi, Bluetooth, Volume, Battery, Control Center, Notification Bell, 6-position screen-edge diagrams, Power/Restart/Close).
- `src/i18n.rs` / `src/instance.rs` (`#![forbid(unsafe_code)]`): 5-locale `.catkeys` catalog loader (`en`, `fr`, `de`, `es`, `ja`) with localized short dates, plus `0600`/`O_NOFOLLOW` single-instance PID guard.
- `src/replicants.rs` (`#![forbid(unsafe_code)]`): Pure-Rust horizontal single-row and vertical multi-row replicant flow math, deterministic clock-box sizing, and pixel-exact `"Status"` view frame computation across all 6 Deskbar positions.
- `cpp/deskbar_bridge.cpp` + `src/bridge.rs`: Zero-fork native Haiku/RenkuOS C++ bridge for `BRoster` app watching/launching/quitting, `BPrivate::get_window_preview` live scaled thumbnails, workspace/window focusing & closing, `BNodeInfo::GetTrackerIcon` HVIF rasterization, embedded `"Status"` `BShelf` replicant host (loading/persisting `/boot/home/config/settings/deskbar/replicants`, `'Algn'` dynamic resize, Light/Dark theme blending, and deadlock-free forwarded `BDeskbar` `AddItem`/`RemoveItem`/`HasItem`/`GetItemInfo`/`CountItems`/`MaxItemSize`/`'iloc'` IPC).
- `src/bin/renku-deskbar.rs` (`#![forbid(unsafe_code)]`): Two-window GPUI shell — Window 0 (`WindowFlags::DESKBAR`, `B_ALL_WORKSPACES`, `B_WILL_ACCEPT_FIRST_CLICK`) and a pre-warmed reusable Window 1 (`WindowFlags::FLOATING | ALL_WORKSPACES | AVOID_FOCUS`) that stays hidden at `0.0%` idle CPU and atomically reveals via `pending_reveal` on fresh frames with zero stale-frame flash.

### Host Tests & Linting (Linux)

```bash
cargo test --target x86_64-unknown-linux-gnu
cargo clippy --target x86_64-unknown-linux-gnu --all-targets -- -D warnings
```

### Cross-Compile & Package for RenkuOS (`x86_64-unknown-haiku`)

```bash
cargo build -Z build-std=std,panic_unwind --release --target x86_64-unknown-haiku
./scripts/build-hpkg.sh
```

### License

MIT — see [LICENSE](LICENSE).
