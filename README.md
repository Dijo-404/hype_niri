<a id="readme-top"></a>

<div align="center">

# Hype Niri

**A monochrome Arch Linux desktop with Niri scrollable tiling, Waybar, and native Rust controls.**

[![Latest release](https://img.shields.io/badge/Latest%20release-555555?style=for-the-badge)](https://github.com/Dijo-404/hype_niri/releases/latest)
[![MIT license](https://img.shields.io/badge/License-MIT-555555?style=for-the-badge)](LICENSE)
![Arch Linux](https://img.shields.io/badge/Arch_Linux-555555?style=for-the-badge&logo=archlinux&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-555555?style=for-the-badge&logo=rust&logoColor=white)

[Quick start](#quick-start) · [Usage](#usage) · [Documentation](#documentation) · [Contributing](#contributing)

</div>

<br/>

<p align="center">
  <img src="docs/assets/desktop.png" alt="Hype Niri desktop showing Waybar, the open notch with its Pomodoro timer, and an Alacritty window" width="820" />
</p>

> [!NOTE]
> This guide follows `main`. See the [v1.0.0 release notes](https://github.com/Dijo-404/hype_niri/releases/tag/v1.0.0) for the original tagged setup.

## Overview

Hype Niri is a set of dotfiles and an interactive installer for a Niri desktop on Arch Linux. It brings together a consistent monochrome theme, keyboard-driven window management, and GTK4 utilities for everyday desktop tasks.

### Features

- **Navigate by keyboard.** Scroll between tiling columns, switch workspaces, and open the app launcher, emoji picker, or clipboard history.
- **Keep controls close.** Waybar shows system status. The notch provides app search, weather, media controls, a Pomodoro timer, and a stopwatch on each display.
- **Manage displays and connections.** Pick a wallpaper with previews, set monitor refresh rates, and manage a saved NetworkManager hotspot from the desktop.
- **Switch power profiles automatically.** Use Performance on AC where supported, Balanced on battery at 30% or above, and Power Saver below 30%.
- **Set up NVIDIA graphics automatically.** The installer picks a driver for your GPU generation; see [NVIDIA drivers](docs/install.md#nvidia-drivers).
- **Get the full desktop by default.** The installer includes browsers, tools, Bluetooth, and offline dictation with Hype Flow.

## Requirements

| Requirement  | Details                                                                                                     |
| :----------- | :---------------------------------------------------------------------------------------------------------- |
| **OS**       | Arch Linux with `pacman`, an interactive terminal, sudo access, and an internet connection for installation |
| **Build**    | Git, `base-devel`, Rust and Cargo 1.92 or newer                                                             |
| **Desktop**  | Niri, GTK4 4.24 or newer, `gtk4-layer-shell`, and `libpulse`                                                |
| **Optional** | Hype Flow's Parakeet worker requires x86-64.                                                                |

See the [core package list](packages/core.txt) for the complete package set.

## Installation

Copy the whole block into an interactive Bash or Zsh terminal as your regular user with sudo access.

```bash
(
  set -o pipefail
  curl -fsSL https://raw.githubusercontent.com/Dijo-404/hype_niri/main/install.sh | bash -s -- install
)
```

The bootstrap keeps the downloaded checkout in `~/hype-niri/source` and registers `~/bin/hype`. Run `~/bin/hype` directly or add `export PATH="$HOME/bin:$PATH"` to your shell startup file. Hype Niri's Zsh configuration adds this path automatically.

Installer confirmations default to Yes after five seconds. Press Enter to accept immediately or `n` to decline. For line prompts, submit `n` with Enter. The installer asks for your sudo password once in a popup, then runs `pacman` and `yay` with their default answers. Their output appears in the installer log.

Use the arrow keys to browse extras, Space to toggle a group, and `a` or `n` to select all or none. Press Enter to review, where the countdown begins. Hype installs `yay` from the AUR if it is missing. The default extras include Hype Flow and the English Parakeet model. Press `Alt+Space` to dictate after logging into Niri. [Extras list](packages/extras.txt)

<details>
<summary><b>Install from a local checkout</b></summary>

<br/>

```bash
git clone https://github.com/Dijo-404/hype_niri.git &&
cd hype_niri &&
./install.sh install
```

The [installation guide](docs/install.md#manual-install) also covers applying individual components.

</details>

### Updating

Run the updater from any directory. Before it opens, `hype` pulls `~/hype-niri/source` and rebuilds itself.

```bash
hype update
```

Choose **Update packages only** and press Enter to review. Hype runs `sudo pacman -Syu` for Arch packages and `yay -Syu --aur` for AUR packages inside the installer window, accepting their default answers.

Choose **Update packages and Hype Niri** to also refresh `~/hype-niri/source` from GitHub `main` and review your saved extras. Use `--plain` for line prompts.

Choose **Update Hype Flow only** to rebuild Hype Flow from its GitHub `main` branch. It needs no password and leaves packages and desktop configs unchanged.

For installations made before the repository layout change, see [Updating](docs/install.md#updating).

### Uninstalling

Log out of Niri and use another session or a TTY. Restore the configurations you want to keep from a `~/.config-backup-*` directory. The installer keeps the oldest backup, which holds your configurations from before the first install, and the two newest. Remove any Hype Niri files that had no previous version. Review the packages and services you enabled separately. See [Dependencies and services](docs/dependencies.md).

## Quick start

Log in to the **Niri** session from your display manager. Then try these shortcuts.

1. Press `Super+A` to find an app. Press `Enter` to launch it.
2. Press `Super+N` to open the notch and try the timer or app search.
3. Press `Super+Shift+W` to choose a wallpaper.
4. With Hype Flow installed, press `Alt+Space` to start dictation and press it again to finish.

## Usage

### Commands

Desktop commands use the installed binaries. Run `hype --help` for installer options.

| Command                                                     | Description                                                |
| :---------------------------------------------------------- | :--------------------------------------------------------- |
| `~/.config/scripts/hype-control --check`                    | Check the native desktop control binary.                   |
| `~/.config/scripts/hype-control --help`                     | List desktop commands.                                     |
| `~/.config/scripts/hype-control auto-power-profile --check` | Inspect the current power policy and D-Bus support.        |
| `~/.config/scripts/hype-control clipboard clear`            | Clear stored clipboard history.                            |
| `~/.config/scripts/hype-control clipboard import-cliphist`  | Import a legacy history using the installed cliphist tool. |
| `~/.config/scripts/hype-control doctor`                     | Show memory, GPU use, niri.service strays and icon caches. |
| `~/.config/scripts/hype-control doctor --perf`              | Same as `doctor`.                                          |
| `~/.config/scripts/hype-notch --toggle`                     | Open or close the notch drawer.                            |
| `./install.sh --help`                                       | Show bootstrap usage from a local checkout.                |

### Keybindings

| Key                         | Action                                   |
| :-------------------------- | :--------------------------------------- |
| `Super+A`                   | Open the app launcher                    |
| `Super+T`                   | Open Alacritty                           |
| `Super+←` / `Super+→`       | Focus the adjacent tiling column         |
| `Super+1` through `Super+0` | Switch to workspaces 1 through 10        |
| `Super+N`                   | Toggle the notch drawer                  |
| `Super+M`                   | Cycle Power Saver, Balanced, Performance |
| `Super+V`                   | Open clipboard history                   |
| `Super+Shift+H`             | Open hotspot settings                    |
| `Super+L`                   | Lock the session                         |
| `Super+Alt+R`               | Reload the desktop shell                 |
| `Alt+Space`                 | Start or finish dictation with Hype Flow |
| `Super+Ctrl+Esc`            | Cancel dictation with Hype Flow          |

See the [full keybinding reference](docs/keys.md).

### Examples

**Use the notch.** Hover over the pill below Waybar for a compact view and move within it to open the controls. Press `Super+N` to pin the drawer and focus search. You can also open controls from the grid button in the file shelf. Press `Esc` to close it. The drawer includes media controls, volume and brightness sliders, a 25-minute focus timer with a five-minute break, and a stopwatch. With Hype Flow installed, it also shows dictation status and controls. The speech worker loads on first use and unloads after 10 idle minutes by default.

**Hold files in the notch.** Hover over the notch and press `Ctrl+V` to paste a screenshot, or drag local files onto the pill. Either action opens the file shelf. Use the folder button beside search to reopen the shelf when it contains files. Drag one item, or drag the grip button to copy them all to another app. Use the **×** on a tile to remove its cached copy, or the trash button to clear the shelf. Every item is a private copy taken when you drop it, so later changes to the original never reach the shelf. On the same btrfs filesystem as `~/.cache`, the copy is an instant clone. A file over 64 MiB that cannot be cloned is copied only while at least 2 GiB stays free. Removing an item never changes the original. Copies in `~/.cache/hype-niri/notch-shelf/` expire after 10 minutes. When the notch restarts after a desktop reload or a crash, it restores copies that have not expired and clears the rest. Quitting the notch clears the shelf.

**Reload the desktop.** Press `Super+Alt+R` to restart Waybar, the notch, the wallpaper daemon, tray applets and the Hype watchers, for example after one of them crashes. Mako reloads its configuration, hypridle restarts when it runs as a service, and a missing Mako, hypridle or Polkit agent starts again. Each display turns black while a small grey pixel octopus rains in, winks and types on a laptop. A progress line under it marks each part as it comes back. Once every part reports, the octopus closes the laptop, waves and the splash fades out. Niri also reloads its configuration. Your windows stay open, a running focus timer or stopwatch keeps counting, and files on the notch shelf stay. If a part does not come back within 10 seconds, a notification names it.

**Copy and paste in Alacritty.** Select text and press `Ctrl+C` to copy it. Press `Ctrl+V` to paste text in the shell or a screenshot in Claude Code. Press `Ctrl+Shift+V` to paste text in any other program. Press `Ctrl+Shift+C` to interrupt a running command.

**Share a connection over Wi-Fi.** Click the hotspot icon in Waybar to toggle sharing. Right-click it or press `Super+Shift+H` for credentials and password settings. The first start creates `Hype-Niri` with a random password. It tries 5 GHz where supported, falls back to 2.4 GHz, and remembers the working band. The hotspot uses WPA2 Personal with AES/CCMP and accepts an 8–63 character ASCII password or a 64-digit hexadecimal key. Internet sharing requires an upstream connection such as Ethernet, USB tethering, or a second Wi-Fi adapter. Starting a hotspot can disconnect Wi-Fi on the selected adapter. Changing an active hotspot password restarts it.

**Pair a Bluetooth keyboard.** With the `bluetooth` group installed, click the Bluetooth icon in Waybar and select **Pair**. If Blueman displays a passkey, type it on the Bluetooth keyboard and press `Enter`.

## Configuration

Edit `~/.config/niri/config.kdl` for keybindings and window rules, `~/.config/niri/outputs.kdl` for display settings, and `~/.config/waybar/config.jsonc` or `~/.config/waybar/style.css` for the bar. The installer preserves saved monitor settings. See the [manual configuration steps](docs/install.md#3-copy-configurations).

A typical output block looks like this. Replace `DP-1` with the name shown by `niri msg outputs`.

```kdl
output "DP-1" {
    scale 1.25
}
```

### Environment variables

| Variable                            | Effect                                                                                                                                                               |
| :---------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `WALLPAPER_DIR`                     | Override the wallpaper directory used by the desktop controls.                                                                                                       |
| `WAYBAR_CONFIG`                     | Override the config path used by `hype-control start-waybar`.                                                                                                        |
| `XDG_STATE_HOME`                    | Override the state root used for clipboard history and the saved wallpaper.                                                                                          |
| `HYPE_CONTROL_BINARY`               | Select the `hype-control` binary used by Python runtime tests.                                                                                                       |
| `HYPE_INSTALL_BINARY`               | Select the `hype-install` binary used by the installer TUI tests.                                                                                                    |
| `CARGO_TARGET_DIR`                  | The Python suites and `tests/nvidia-sim.sh` look for debug binaries in this Cargo build directory, `target/` by default.                                             |
| `HYPE_GUI_CASE`                     | Run only the `tests/gui.py` checks whose name contains this text.                                                                                                    |
| `HYPE_NOTCH_SCREENSHOT`             | Save a PNG of the notch from the GUI parity check to this path.                                                                                                      |
| `HWMON_ROOT`, `THERMAL_ROOT`        | Read temperature sensors from these directories instead of `/sys/class/hwmon` and `/sys/class/thermal`, as the native tests do.                                      |
| `HYPE_TUI_PREVIEW`, `HYPE_TUI_SIZE` | Write ANSI previews of each installer page to this directory when `cargo test -p hype-install every_page_shows_its_text` runs, at `WIDTHxHEIGHT` (default `100x30`). |

### Files it creates

| Path                                             | Contents                                                                                                                                 |
| :----------------------------------------------- | :--------------------------------------------------------------------------------------------------------------------------------------- |
| `~/.config-backup-*`                             | Copies of existing configurations and shell files that the installer backs up before replacement. The oldest and the two newest are kept |
| `~/.config/niri/outputs.kdl`                     | Saved display configuration                                                                                                              |
| `~/.config/hype-niri/optional-groups`            | Selected extras                                                                                                                          |
| `~/.config/scripts/`                             | Installed desktop binaries and compatibility links                                                                                       |
| `~/.local/state/niri/current_wallpaper`          | Symlink to the selected wallpaper by default                                                                                             |
| `~/.local/state/niri/lock_wallpaper`             | Symlink hyprlock reads: a lock-sized JPEG copy of the wallpaper in `lock_cache/`, or the wallpaper itself                                |
| `~/.local/state/hype-niri-clipboard/history.bin` | Private clipboard history by default                                                                                                     |
| `~/.cache/hype-niri/cargo-target/`               | Reusable Cargo build artifacts, shared with `install.sh` and cleared when the Rust toolchain changes                                     |
| `~/.cache/hype-niri/flow-target/`                | Reusable Hype Flow build artifacts                                                                                                       |

## Privacy and safety

- Clipboard history keeps supported text and images locally, up to 750 entries, 8 MiB per entry, and 32 MiB total. It skips selections marked as sensitive by supported clipboard hints.
- The notch requests IP-based weather from wttr.in every 30 minutes. Selecting the web search result opens the query in DuckDuckGo in your default browser.
- Hype Flow transcribes locally after the initial model download. The notch receives dictation state and microphone levels over session D-Bus. Transcript text stays with Hype Flow and the dictation output it produces.
- The installer asks before replacing backed-up configurations or applying optional changes such as a display-manager switch or firewall setup.

## How it works

```mermaid
flowchart LR
    A["Bash bootstrap"] --> B["Rust installer"]
    B --> C["Niri and Waybar configuration"]
    B --> D["Native desktop binaries"]
    C -->|"Shortcuts and status modules"| D
    D -->|"Wayland, Niri IPC, and D-Bus"| E["Desktop services"]
```

`hype-control` handles desktop actions and dialogs. `hype-status` is the GTK-free headless binary: it streams temperature and hotspot state to Waybar, runs the clipboard and power-profile watchers and the Caffeine holder, and handles volume, microphone, brightness and media keys, so these start in a few milliseconds. A single GTK4 layer-shell process renders the notch on each active display and follows GTK's reduced-motion setting. Display changes are checked with the installed `niri validate`, and Cargo pins the wallpaper client protocol to awww 0.12.1.

## Tech stack

| Component                  | Tool                                                                                                                                           |
| :------------------------- | :--------------------------------------------------------------------------------------------------------------------------------------------- |
| **Compositor and bar**     | [Niri](https://github.com/YaLTeR/niri), [Waybar](https://github.com/Alexays/Waybar)                                                            |
| **Native UI**              | [Rust](https://www.rust-lang.org/), [GTK4](https://www.gtk.org/), [GTK4 Layer Shell](https://github.com/wmww/gtk4-layer-shell)                 |
| **Terminal and shell**     | [Alacritty](https://github.com/alacritty/alacritty), [Zsh](https://www.zsh.org/)                                                               |
| **Notifications and lock** | [Mako](https://github.com/emersion/mako), [Hypridle](https://github.com/hyprwm/hypridle), [Hyprlock](https://github.com/hyprwm/hyprlock)       |
| **Audio and wallpaper**    | [PipeWire](https://pipewire.org/), [WirePlumber](https://pipewire.pages.freedesktop.org/wireplumber/), [awww](https://codeberg.org/LGFae/awww) |

## Project structure

```text
.
├── install.sh     # Source-build bootstrap
├── config/        # Desktop configs copied to ~/.config (Niri, Waybar, Hypr, Zsh, ...)
├── system/        # Polkit rules, Stealth payload, and systemd units
├── crates/        # Rust workspace: installer, native controls, notch, Blueman keys
├── packages/      # core.txt packages and extras.txt groups enabled by default
├── docs/          # Installation, dependencies, keybindings, and aliases
├── tests/         # Bootstrap and desktop regression suites
└── wallpapers/    # Bundled wallpapers
```

## Development

```bash
git clone https://github.com/Dijo-404/hype_niri.git
cd hype_niri
sudo pacman -Syu --needed base-devel rust gtk4 gtk4-layer-shell libpulse niri
cargo test --workspace --locked
cargo build --workspace --locked
```

The display unit tests run the installed `niri validate`. Run the regression suites against the debug binaries. The runtime tests use private Bubblewrap and D-Bus fixtures and need `python-gobject`, `bubblewrap`, and `dbus`; the Stealth checks in `tests/native.py` also need `nftables` and unprivileged user namespaces. The GUI suite and the Blueman module check in `tests/native.py` create a private headless Sway session and require Sway and `wtype`; the Blueman check also needs `gtk3`, and the reload splash check needs `grim`. Sway, `swaymsg` and `grim` are also found in `~/.cache/hype-niri/notch-build-deps/usr/bin`, with their libraries in its `lib` directory, when they are not installed.

```bash
/usr/bin/python3 tests/bootstrap.py
/usr/bin/python3 tests/installer.py
/usr/bin/python3 tests/runtime.py
/usr/bin/python3 tests/native.py
/usr/bin/python3 tests/media.py
/usr/bin/python3 tests/session.py
/usr/bin/python3 tests/gui.py
./target/debug/hype-control --check
./target/debug/hype-notch --check
./target/debug/hype-status --check
./target/debug/stealth version
```

Run the lint and formatting checks before submitting changes.

```bash
shellcheck install.sh
shfmt -d install.sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
prettier --check . --ignore-unknown
ruff check tests
ruff format --check tests
```

## Troubleshooting

<details>
<summary><b>Niri validation reports a missing outputs.kdl</b></summary>

<br/>

The installer creates `outputs.kdl`. To validate a fresh checkout without installing, run this from the repository root.

```bash
touch config/niri/outputs.kdl
niri validate -c config/niri/config.kdl
```

</details>

<details>
<summary><b>Cargo cannot find gtk4-layer-shell-0</b></summary>

<br/>

Install the `gtk4-layer-shell` package, then verify that `pkg-config` can find it.

```bash
sudo pacman -Syu --needed gtk4-layer-shell
pkg-config --modversion gtk4-layer-shell-0
```

For a user-local library install, add its `lib/pkgconfig` directory to `PKG_CONFIG_PATH`.

</details>

## Documentation

| Guide                                             | What's in it                                                   |
| :------------------------------------------------ | :------------------------------------------------------------- |
| [Installation](docs/install.md)                   | Manual setup, service configuration, and troubleshooting       |
| [Keybindings](docs/keys.md)                       | Window management, workspace navigation, and desktop shortcuts |
| [Dependencies and services](docs/dependencies.md) | Core packages, optional groups, and native replacements        |
| [Zsh aliases](docs/aliases.md)                    | Shell shortcuts and optional tools                             |

## Contributing

Open an issue for bugs or feature requests. Include your Niri version, the relevant optional groups, and steps to reproduce a bug. Pull requests should include the checks you ran. [GitHub Issues](https://github.com/Dijo-404/hype_niri/issues)

## License

Released under the [MIT License](LICENSE). See the [Waybar icon credits](config/waybar/icons/README.md) for bundled icons.

<br/>

<div align="center">
  <sub>Built by <a href="https://github.com/Dijo-404">Dijo-404</a> · <a href="#readme-top">Back to top</a></sub>
</div>
