# RenkuDeskbar (`Deskbar`)

[![CI](https://github.com/ltouati/RenkuDeskbar/actions/workflows/ci.yml/badge.svg)](https://github.com/ltouati/RenkuDeskbar/actions/workflows/ci.yml)

A modern Deskbar for RenkuOS with pinned apps, live window previews, all six screen positions, and native Haiku replicants.

![RenkuDeskbar — Bottom Bar and Live Window Preview (Light mode)](docs/screenshots/deskbar-live-preview.png)

| Bottom Bar & Replicant Tray — Light mode | Top Bar — Dark mode |
| :---: | :---: |
| ![RenkuDeskbar Bottom Light](docs/screenshots/deskbar-bottom-light.png) | ![RenkuDeskbar Top Dark](docs/screenshots/deskbar-dark-preview.png) |
| **Searchable Applications Menu** | **6-Position Switcher — French** |
| ![RenkuDeskbar Menu Apps](docs/screenshots/deskbar-menu-apps.png) | ![RenkuDeskbar Position Menu French](docs/screenshots/deskbar-position-menu-fr.png) |
| **Deskbar Preferences — Dark mode (French)** | |
| ![RenkuDeskbar Preferences Dark French](docs/screenshots/deskbar-prefs-dark-fr.png) | |

## What it does

- **All 6 native screen positions:** Switch live between Bottom, Top, Top-Right, Top-Left, Bottom-Right, and Bottom-Left across all workspaces with zero restart, in Compact (`36 px`), Standard (`44 px`), or Large (`52 px`) bar sizes.
- **Pinned apps & running app switcher:** Drag to reorder pins on the bar, drop apps from Tracker to pin, right-click any icon to open, pin/unpin, or quit, and spot running or active apps at a glance.
- **Live window previews on hover:** Hover over any running app to preview live scaled thumbnails of its open windows, click to switch across workspaces, close individual windows with `×`, or open a new window — using 0% CPU while hidden.
- **Searchable RenkuOS menu:** Browse Applications, Recent, Preferences, and Position tabs; start typing to filter apps with a blinking caret (disarmed to 0 Hz when closed), open folders with arrow keys, and scroll smoothly with an interactive draggable scrollbar.
- **Native Haiku replicant tray & clock:** Hosts real Deskbar add-ons (`ProcessController`, `desklink`, `NetworkStatus`, `PowerStatus`, `RenkuShellTray`, and third-party `BDeskbar` replicants) alongside Spotlight, Mission Control, and a localized clock/date.
- **Preferences panel & safe preview mode:** Adjust layout, bar size, auto-hide, edge reveal, clock format, and boot autostart in **Preferences → RenkuDeskbar**. Runs safely side-by-side (`--preview`) if the classic Deskbar is active, or replaces it (`--replace`) with full `BDeskbar` IPC compatibility.
- **5 languages & HiDPI scaling:** English, French, German, Spanish, and Japanese catalogs matching your Haiku Locale settings, with Light/Dark themes and live system font scaling.

## Quick Start

Install the package on RenkuOS (`x86_64`):

```sh
pkgman install renku_deskbar
```

Open **Preferences → RenkuDeskbar** to configure layout or boot autostart, or launch from Terminal:

```sh
renku-deskbar --preview        # Safe side-by-side preview (default if Deskbar is running)
renku-deskbar --replace        # Replace the system Deskbar (application/x-vnd.Be-TSKB)
renku-deskbar-prefs            # Open Deskbar Preferences
```

## Keyboard Shortcuts

While the RenkuOS menu or Preferences window is open:

| Action | Shortcut |
| :--- | :--- |
| Filter applications & preferences | Type any text |
| Move selection | `Up` / `Down` |
| Open / close subfolder (empty search) | `Right` / `Left` |
| Launch app or open subfolder | `Enter` |
| Delete search character or go up a folder | `Backspace` |
| Clear search, dismiss popover, or close Preferences | `Esc` |

<details>
<summary><strong>Command-Line Options</strong></summary>

```sh
# Deskbar
renku-deskbar --preview                           # Run alongside an existing Deskbar
renku-deskbar --replace                           # Stop existing Deskbar and claim system Deskbar
renku-deskbar --position <bottom|top|left-top|right-top|left-bottom|right-bottom>
renku-deskbar --appearance <dark|light>           # Override Light or Dark appearance
renku-deskbar --locale <en|fr|de|es|ja>           # Override UI language
renku-deskbar --open-preview <APP|any>            # Open live window preview on startup
renku-deskbar --open-menu[=<applications|recent|preferences|position|folder:<path>>]
renku-deskbar --help

# Deskbar Preferences
renku-deskbar-prefs --tab <0|1|layout|clock|startup|boot>
renku-deskbar-prefs --appearance <dark|light>     # Preserves live HiDPI font metrics
renku-deskbar-prefs --locale <en|fr|de|es|ja>
renku-deskbar-prefs --headless-frames <N>         # Render N headless frames and exit
renku-deskbar-prefs --help
```

</details>

<details>
<summary><strong>Building from Source</strong></summary>

Run host unit tests and lints on Linux:

```sh
cargo test --target x86_64-unknown-linux-gnu
cargo clippy --target x86_64-unknown-linux-gnu --all-targets -- -D warnings
```

Cross-compile and build the `.hpkg` archive for RenkuOS (`x86_64`):

```sh
cargo build -Z build-std=std,panic_unwind --release --target x86_64-unknown-haiku
./scripts/build-hpkg.sh
```

</details>

<details>
<summary><strong>Architecture &amp; Privacy/Security</strong></summary>

- **Safe Rust shell (`#![forbid(unsafe_code)]`):** Geometry solver (`src/position.rs`), pinned-app store (`src/pinned.rs`), hover state machine (`src/preview.rs`), replicant layout math (`src/replicants.rs`), and both GPUI binaries (`renku-deskbar` and `renku-deskbar-prefs`).
- **Isolated native C++ bridge (`cpp/deskbar_bridge.cpp`):** Connects to `BRoster`, `BNodeInfo::GetTrackerIcon`, `BPrivate::get_window_preview`, native `"Status"` `BShelf` replicant hosting, and `BDeskbar` IPC (`application/x-vnd.Be-TSKB`).
- **Hardened local state & low idle overhead:** Settings, pinned apps, and single-instance PID locks use `0600`/`O_NOFOLLOW` atomic writes validated before replacing a live Deskbar; the reusable preview/menu window stays hidden at 0% idle CPU when dismissed.

</details>

## License

MIT — see [LICENSE](LICENSE).
