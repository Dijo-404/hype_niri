# Hype Niri -- Installation Guide

## Quick Install (Recommended)

The automated installer can refresh mirrors, performs a required Arch keyring and full system upgrade, installs packages, backs up and copies configurations, sets up Zsh and GTK theming, enables desktop services and memory pressure protection with `systemd-oomd`, and offers optional firewall, Cloudflare WARP, and Stealth configuration.

The installer builds the native Rust desktop controls and GTK4 notch before replacing configurations. It builds the privileged Stealth backend when the optional Stealth setup is selected and confirmed. Core packages include GTK4 4.24+, Rust 1.92+, `gtk4-layer-shell` and `libpulse`. OBS Studio and Neovim/LazyVim require the `media` and `editor-neovim` optional groups. When `editor-neovim` is selected, the installer downloads the official LazyVim starter, backs up any existing non-LazyVim Neovim configuration, and retains existing LazyVim settings. Plugins download when you first open `nvim`; run `:LazyHealth` afterward.

```bash
(
  set -o pipefail
  curl -fsSL https://raw.githubusercontent.com/Dijo-404/hype_niri/main/install.sh | bash -s -- install
)
```

The Bash bootstrap downloads `main` into `~/hype-niri/source`, builds `hype-install` without GTK dependencies, and registers `~/bin/hype`. If Git, Rust or compilation tools are missing, it asks before installing them with a full Arch upgrade. Local builds may take several minutes on the first run. Use `--setup-cli` to register the command by itself.

For a local checkout, run:

```bash
git clone https://github.com/Dijo-404/hype_niri.git &&
cd hype_niri &&
./install.sh install
```

Run the installer as your regular user with sudo access. Installer confirmations default to Yes after five seconds. Press Enter to accept or `n` to decline. For line prompts, submit `n` with Enter. Declining a required configuration backup stops the installation.

In the extras checklist, Space toggles a group, `a` selects all, and `n` selects none. Press Enter to review and start the countdown. Use Page Up and Page Down to browse activity. The installer asks for your sudo password in a popup, then `pacman`, `yay` and `makepkg` run in the window with their default answers. With `--plain`, they prompt in the terminal.

Run `~/bin/hype update` from any directory to choose a package update or a package and desktop update. Add `--plain` for line prompts. Hype Niri's Zsh configuration adds `~/bin` to `PATH`, which lets you run `hype update`. Run `./install.sh` from a checkout to open the action menu. A completed install from the menu also registers `~/bin/hype`.

> [!TIP]
> Powerlevel10k is pre-configured when `shell-extras` is selected. Run `p10k configure` if you want to customize it.

> [!NOTE]
> If `yay` is missing, Hype installs `yay-bin` from the Arch User Repository. `makepkg` runs as your regular user and installs the package with sudo.

---

## Manual Install

If you prefer to selectively apply configurations, follow these manual steps. Back up existing files before replacing them.

### 1. Install Required Packages

`packages/core.txt` contains core desktop and build requirements. Press Enter or answer `y` at the extras prompt to install all groups in `packages/extras.txt`. Answer `n` for core only or `custom` to select groups by number or name. For example, enter `browser-firefox editor-neovim bluetooth`. Existing packages are retained when you change the selection. See [Dependencies and Services](dependencies.md).

The default extras include `hype-flow` and the English Parakeet model. The `desktop-integrations` phase sets up the Niri shortcuts and background startup. When run inside Niri, it also requests an immediate background launch. New Hype Flow configurations use `Alt+Space` for dictation.

For smoother downloads, refresh mirrors before installing packages. If `reflector` is already installed, use it:

```bash
sudo cp /etc/pacman.d/mirrorlist /etc/pacman.d/mirrorlist.hype-niri.bak
sudo reflector --protocol https --latest 30 --sort rate --save /etc/pacman.d/mirrorlist
```

If `reflector` is not installed yet, the automated installer can download a fresh HTTPS mirrorlist directly from Arch's mirror status service before package installation. The installer saves the original list once as `/etc/pacman.d/mirrorlist.hype-niri.bak`. If Hype Niri or `reflector` ranked the current list in the last 7 days, the installer offers to keep it. When archlinux.org cannot be reached, it warns, keeps the current mirrors and continues.

Then update the keyring and complete the full system upgrade before installing new packages:

```bash
sudo pacman -Sy --needed archlinux-keyring
sudo pacman -Syu
```

```bash
sudo pacman -S --needed rust base-devel
cargo build -p hype-install --release --locked
./target/release/hype-install --source "$PWD" --phase packages
```

### 2. Back Up Existing Configs

Back up the desktop, scripts, theme settings, shell files, and any existing Stealth staging before overwriting them. This preserves files and symlinks:

```bash
BACKUP_DIR="$(mktemp -d "$HOME/.config-backup-$(date +%Y%m%d-%H%M%S).XXXXXX")"
for target in \
    .config/niri .config/waybar .config/scripts .config/alacritty \
    .config/mako .config/fastfetch .config/hypr \
    .config/gtk-3.0 .config/gtk-4.0 .config/autostart .config/fontconfig \
    .config/mimeapps.list \
    .config/systemd/user .config/wireplumber \
    .local/share/icons/Papirus-Dark \
    .zshrc .p10k.zsh .local/share/stealth .local/share/privacy-shield; do
    if [ -e "$HOME/$target" ] || [ -L "$HOME/$target" ]; then
        mkdir -p "$BACKUP_DIR/$(dirname "$target")"
        cp -a "$HOME/$target" "$BACKUP_DIR/$target"
    fi
done
```

### 3. Copy Configurations

Build the native programs before copying configuration. Display changes are checked with the installed `niri validate`. Wallpaper IPC is pinned to awww 0.12.1; update that Rust dependency alongside awww upgrades. Then move the dotfiles and binaries to their respective locations in your home directory.

```bash
cargo build --release --locked -p hype-notch --bin hype-notch -p hype-desktop --bin hype-control --bin hype-status -p hype-blueman-keys --lib
./target/release/hype-control --check
./target/release/hype-notch --check
./target/release/hype-status --check

mkdir -p ~/.config
./target/release/hype-install --source "$PWD" --phase user-dirs

cp -r config/niri config/waybar config/alacritty config/mako config/fastfetch config/hypr ~/.config/
mkdir -p ~/.config/scripts
install -m 755 target/release/hype-control target/release/hype-notch target/release/hype-status ~/.config/scripts/
install -m 644 target/release/libhype_blueman_keys.so ~/.config/scripts/
mkdir -p ~/.config/systemd/user
cp system/systemd/user/hype-*.service ~/.config/systemd/user/
systemctl --user daemon-reload
touch ~/.config/niri/outputs.kdl

cp config/zsh/.zshrc ~/
cp config/zsh/.p10k.zsh ~/

./target/release/hype-install --source "$PWD" --phase desktop-integrations
# Optional: explicitly install/configure the LazyVim starter
# ./target/release/hype-install --source "$PWD" --phase lazyvim
```

Keep conda, Bun, a user-local Node.js or other toolchain setup from your old `~/.zshrc` in `~/.zshrc.local`, which Hype's `.zshrc` sources last.

The `user-dirs` phase also creates `~/pictures/screenshots` and `~/pictures/wallpapers`, and copies the repository wallpapers without replacing existing files.

The Niri configuration sets `DE=generic`, so `xdg-open` and `xdg-settings` skip their X11 `xprop` checks and do not start Xwayland.

A running Waybar reloads only its style when the files change. The installer's `configs` phase sends it `SIGUSR2` so the configuration reloads too; after a manual copy, run `pkill -USR2 -x waybar`.

When editing `~/.config/niri/outputs.kdl`, keep each output block's opening
line as `output "name" {`, with each setting and the closing brace on separate
lines. Display helpers reject compact blocks before changing monitor settings.

### 4. Apply Dark Theme (GTK + dconf)

Set the dark theme for GTK apps. Apply via `dconf` so GNOME apps such as Nautilus pick it up immediately.

```bash
mkdir -p ~/.config/gtk-3.0 ~/.config/gtk-4.0

cat > ~/.config/gtk-3.0/settings.ini << 'EOF'
[Settings]
gtk-theme-name=Adwaita-dark
gtk-icon-theme-name=Papirus-Dark
gtk-cursor-theme-name=Adwaita
gtk-cursor-theme-size=24
gtk-font-name=JetBrains Mono 10
gtk-application-prefer-dark-theme=true
EOF

cp ~/.config/gtk-3.0/settings.ini ~/.config/gtk-4.0/settings.ini

dconf write /org/gnome/desktop/interface/color-scheme   "'prefer-dark'"
dconf write /org/gnome/desktop/interface/gtk-theme      "'Adwaita-dark'"
dconf write /org/gnome/desktop/interface/icon-theme     "'Papirus-Dark'"
dconf write /org/gnome/desktop/interface/cursor-theme   "'Adwaita'"
dconf write /org/gnome/desktop/interface/cursor-size    "24"
dconf write /org/gnome/desktop/interface/font-name      "'JetBrains Mono 10'"
dconf write /org/gnome/desktop/interface/monospace-font-name "'JetBrains Mono 10'"
dconf write /org/gnome/desktop/interface/document-font-name  "'JetBrains Mono 10'"

mkdir -p ~/.config/fontconfig/conf.d
cp config/fontconfig/60-hype-niri-fonts.conf ~/.config/fontconfig/conf.d/

(umask 022 && papirus-folders -C grey --theme /usr/share/icons/Papirus-Dark)

# Octopus icon for ~/hype-niri.
install -m 0644 config/icons/hype-niri-folder.svg ~/hype-niri/.folder.svg
gio set ~/hype-niri metadata::custom-icon "file://$HOME/hype-niri/.folder.svg"

# Apply matching Wi-Fi and Bluetooth outline icons in the user theme.
./target/release/hype-install --source "$PWD" --phase tray-icons
```

`papirus-folders` rebuilds the icon caches with your umask, so the subshell sets `022`. If GTK apps load slowly after an earlier run with a stricter umask, run `sudo chmod 0644 /usr/share/icons/Papirus*/icon-theme.cache`.

### 5. System-Wide Setup

These steps require elevated privileges (`sudo`).

```bash
sudo sed -i 's/^#Color$/Color/' /etc/pacman.conf
sudo sed -i 's/^#ParallelDownloads.*/ParallelDownloads = 6/' /etc/pacman.conf

sudo cp system/polkit/*.rules /etc/polkit-1/rules.d/

sudo systemctl enable --now NetworkManager power-profiles-daemon
# Optional, after selecting/installing bluetooth:
# sudo systemctl enable --now bluetooth
# Optional, after selecting/installing docker:
# ./target/release/hype-install --source "$PWD" --phase docker-socket
# sudo usermod -aG docker "$USER"   # log out/in before using docker without sudo

systemctl --user enable --now pipewire.socket pipewire-pulse.socket wireplumber.service gnome-keyring-daemon.socket
systemctl --user enable --now hype-auto-power-profile.service
systemctl --user enable hypridle 2>/dev/null || true

sudo mkdir -p /etc/systemd/logind.conf.d
sudo tee /etc/systemd/logind.conf.d/10-hype-niri-lid.conf >/dev/null << 'EOF'
[Login]
HandleLidSwitch=suspend
HandleLidSwitchExternalPower=suspend
# Docked (external monitor): don't suspend; niri blanks the built-in panel.
HandleLidSwitchDocked=ignore
LidSwitchIgnoreInhibited=yes
HoldoffTimeoutSec=0s
InhibitDelayMaxSec=15
EOF
```

Niri starts the sleep and clipboard watcher user services. The sleep watcher subscribes to logind, confirms the session lock, and blanks the displays before releasing the sleep delay inhibitor. Hyprlock uses the wallpaper without capturing desktop frames for its transitions. Caffeine pauses idle timeouts and keeps its setting across suspend. Hypridle continues to handle idle timeouts and display restoration after resume. Explicit suspend requests stop if locking fails. External sleep requests can still proceed when `InhibitDelayMaxSec` expires, so this setting bounds the available lock preparation time.

To switch to Ly at the next boot, review your current display manager first. Arch ships `ly@tty2.service`. Enable it successfully before disabling an existing display manager, then reserve its TTY:

```bash
systemctl status display-manager.service --no-pager
sudo systemctl enable ly@tty2.service && sudo systemctl disable getty@tty2.service
```

If another display manager is enabled, disable its service only after deciding to replace it with Ly. Select **Niri** at the next Ly login.

#### Automatic power profiles

The user service follows charger and battery events without polling:

| Power source            | Profile     |
| ----------------------- | ----------- |
| Charger connected       | Performance |
| Battery at 30% or above | Balanced    |
| Battery below 30%       | Power Saver |

Hardware without Performance support falls back to Balanced. Manual Waybar selections last until the next charger or battery-threshold change. The service stops with the graphical session.

```bash
~/.config/scripts/hype-control auto-power-profile --check
systemctl --user status hype-auto-power-profile.service
```

With `docker` selected, Docker starts on demand through `docker.socket`; an existing service with running containers is preserved. WirePlumber handles headphone routing and suspends idle audio devices after five seconds. The installer removes the old audio-jack unit only when its expected script is missing, excludes dependency/cache directories from file indexing while retaining existing exclusions, and masks the resident localsearch indexer once (a later `systemctl --user unmask localsearch-3.service` stays in place).

#### Memory pressure protection (systemd-oomd)

The automated installer enables this by default. To apply only OOM protection on an existing setup, run from the repository:

```bash
./target/release/hype-install --setup-oomd "$PWD"
```

The script installs three files and runs `sudo systemctl enable --now systemd-oomd.service`:

- `system/systemd/user/app.slice.d/60-hype-niri-oomd.conf` goes to `/etc/systemd/user/app.slice.d/`. It makes each user's `app.slice`, where apps run, a systemd-oomd kill candidate. Niri, Waybar, the notch, the wallpaper daemon, PipeWire and the portals run in `session.slice`, which systemd-oomd does not monitor.
- `system/systemd/user.conf.d/60-hype-niri-oom.conf` goes to `/etc/systemd/user.conf.d/`. It sets `DefaultOOMPolicy=continue`. When the kernel OOM killer ends one process, its unit keeps running. With the systemd default, `stop`, losing Xwayland would stop the whole Niri session, and losing one helper would stop the whole app.
- `system/systemd/user/niri.service.d/60-hype-niri-oomd.conf` goes to `/etc/systemd/user/niri.service.d/`. It sets `ManagedOOMPreference=avoid` in case a parent group is monitored again. systemd honors this preference for swap exhaustion kills only on root-owned groups.

Earlier versions installed `/etc/systemd/system/user@.service.d/60-hype-niri-oomd.conf`, which monitored all of `user@<UID>.service`. A swap kill there could select Niri and end the session, so the installer deletes that file and reloads systemd. It does this only after the running user manager reports the new policy, or when no user manager is running, so a failed update keeps the old protection. The installer reloads the running user manager, so the policy applies without restarting the desktop. `DefaultOOMPolicy` applies at the next login at the latest. Arch includes the daemon in its `systemd` package; this policy requires systemd 257 or newer, cgroup v2, and PSI.

Apps are monitored for memory pressure above **40% for 10 seconds**, plus the default swap exhaustion threshold. The pressure percentage measures time stalled waiting for memory, rather than RAM usage. This reduces the chance that runaway agent tests freeze the desktop; it does not guarantee a kill within ten seconds of allocation starting. Keep swap enabled so the daemon has time to react.

OOMD kills all processes in the selected application group. An agent inside an editor or terminal may cause that entire application to close. Use **niri-session** so applications run in separate systemd groups. Apps started from the launcher, the notch, default-app shortcuts, Waybar clicks and the tray each get their own `app-hype-<app>-<pid>.scope`, so they do not share a group with the command that started them. Niri starts other programs in their own `app-niri-*.scope`. The exceptions:

- Apps that D-Bus starts, such as Nautilus, run in `app-dbus-:1.N-<id>.slice` units.
- Chromium and Electron apps, such as VS Code, move themselves into scopes of their own.
- The autostart network applet runs in `app-nm-applet@autostart.service`, together with any window it opens.
- A process that runs inside `niri.service` itself is never a kill candidate. Only Niri, Xwayland and xwayland-satellite belong there, so `hype-install --phase validate` warns when Niri holds more than five processes.

For memory-intensive tests, an explicit cap in a separate scope provides additional protection:

```bash
systemd-run --user --scope -p MemoryMax=4G -p MemorySwapMax=1G -- your-test-command
```

Verify monitoring and inspect previous kills:

```bash
systemctl is-enabled systemd-oomd.service
systemctl is-active systemd-oomd.service
oomctl --no-pager
systemctl --user show niri.service -p OOMPolicy
journalctl -u systemd-oomd.service --no-pager -n 30
```

`oomctl` should list `/user.slice/user-<UID>.slice/user@<UID>.service/app.slice` under both swap and memory pressure monitoring, and `OOMPolicy` should be `continue`. Merely enabling the daemon without a monitored-group policy provides no proactive protection. See the [systemd OOMD documentation](https://github.com/systemd/systemd/blob/main/man/systemd-oomd.service.xml) for how groups are selected.

#### Desktop tuning

The system phase asks before installing these files. They load at every boot, and the installer also applies them immediately. The step needs the `zram-generator` package, which the packages phase installs; without it the installer skips the step, because `vm.swappiness = 180` with disk swap alone would swap heavily:

- `system/sysctl.d/60-hype-niri-memory.conf` goes to `/etc/sysctl.d/`. It starts background reclaim earlier (`vm.watermark_scale_factor = 125`, `vm.watermark_boost_factor = 0`) and writes dirty pages back in 64 MiB to 256 MiB batches instead of a share of RAM. zram is the swap device with the highest priority, so `vm.swappiness = 180` swaps idle app memory before dropping file cache, and `vm.page-cluster = 0` reads swap back one page at a time.
- `system/tmpfiles.d/60-hype-niri-memory.conf` goes to `/etc/tmpfiles.d/`. It sets transparent huge pages to `madvise` and the multi-gen LRU `min_ttl_ms` to 1000, which keeps the last second of each working set in memory and prevents thrashing. 1000 is the value the kernel documentation uses as its example. When that working set no longer fits, the kernel OOM killer ends a process right away instead of waiting for systemd-oomd. With `DefaultOOMPolicy=continue` from the OOM protection step, only that process ends. The file also turns off zswap, which would compress pages a second time in front of zram. It turns on Intel HWP dynamic boost, which raises the CPU frequency right after I/O waits such as app launches. Systems without zswap or HWP skip those lines.
- `system/zram-generator.conf.d/60-hype-niri.conf` goes to `/etc/systemd/zram-generator.conf.d/`. It sizes the `zram0` swap device to half of RAM with zstd compression. It overrides `zram-size` in an existing `/etc/systemd/zram-generator.conf`. When `zram0` is not in use, the installer starts it right away. The installer never turns off swap that is in use, so a new size for an active `zram0` applies after the next reboot.
- `system/systemd/user.slice.d/`, `system/systemd/user-.slice.d/` and `system/systemd/user@.service.d/60-hype-niri-memory.conf` go to the matching directories in `/etc/systemd/system/`. `system/systemd/user/session.slice.d/60-hype-niri-memory.conf` goes to `/etc/systemd/user/session.slice.d/`. Together they give `session.slice` `MemoryLow=512M`, so the kernel reclaims memory from apps before Niri (including Xwayland), PipeWire, WirePlumber, the portals and GVfs. Each parent group needs the same value, because the smallest value in the chain limits the protection. Waybar, the notch and the wallpaper daemon run in `session.slice` scopes and share this protection. Mako runs in an app scope and is not protected.
- `system/coredump.conf.d/60-hype-niri.conf` goes to `/etc/systemd/coredump.conf.d/`. It limits processed and stored cores to 1 GiB, so a crashing multi-GB app does not spend seconds compressing and writing its core while memory is short. Larger crashes still get a journal entry, but no usable core.
- `system/journald.conf.d/60-hype-niri.conf` goes to `/etc/systemd/journald.conf.d/`. It caps the persistent journal at 500 MiB instead of up to 4 GiB, so `journalctl` scans stay fast. Log history gets shorter.
- `system/systemd/ldconfig.service.d/60-hype-niri.conf` goes to `/etc/systemd/system/ldconfig.service.d/`. Pacman rebuilds the linker cache after each update, so boot skips that rebuild unless the cache is missing. Run `sudo ldconfig` after changing library paths outside pacman.

A program that benefits from huge pages can still request them. For example, run a glibc program with `GLIBC_TUNABLES=glibc.malloc.hugetlb=1`. `hype-install --phase validate` warns when an installed sysctl or tmpfiles value is not active, for example because another file overrides it.

Check the active values:

```bash
sysctl vm.watermark_scale_factor vm.watermark_boost_factor vm.dirty_bytes vm.dirty_background_bytes vm.swappiness vm.page-cluster
cat /sys/kernel/mm/transparent_hugepage/enabled /sys/kernel/mm/lru_gen/min_ttl_ms
zramctl
systemctl --user show session.slice -p MemoryLow
```

To undo the tuning, delete the files and reboot.

#### SSD TRIM

The system phase enables `fstrim.timer`, which trims mounted filesystems once a week. It enables the timer but does not start a trim.

dm-crypt blocks TRIM unless the boot configuration allows it. When an encrypted disk blocks TRIM on an SSD that supports it, the installer asks before allowing TRIM. The answer defaults to Yes. TRIM keeps the SSD fast. Someone holding the disk can see which blocks are free, but not their contents.

The installer edits the files that carry `cryptdevice=` or `rd.luks.*` options for that disk:

1. `/etc/kernel/cmdline` and `/etc/cmdline.d/*.conf`, which mkinitcpio embeds in unified kernel images. It adds `allow-discards` to the `cryptdevice=` options, or `rd.luks.options=discard` for `rd.luks.*`. Then it runs `sudo mkinitcpio -P`.
2. `GRUB_CMDLINE_LINUX` or `GRUB_CMDLINE_LINUX_DEFAULT` in `/etc/default/grub`, with the same change. It edits GRUB only when no file from item 1 carries the options, or when `/boot/grub/grub.cfg` exists and no systemd-boot or unified kernel image reports itself in the EFI variables. Then it runs `sudo grub-mkconfig -o /boot/grub/grub.cfg`.
3. The `options` lines of systemd-boot entries in `/boot/loader/entries/`.
4. The options column of `/etc/crypttab.initramfs`, where it adds `discard`. Then it runs `sudo mkinitcpio -P`.

The installer reads files that only root can read, such as those under a `0700` `/boot`, with `sudo`. When a file cannot be read, it changes nothing. When `mkinitcpio`, `grub-mkconfig` or `/boot/grub/grub.cfg` is missing, it reports what is missing and changes nothing. Each changed file keeps a copy next to it, named `<file>.hype-niri-<seconds>.bak`. When a write or rebuild fails, the installer restores the previous files and runs `sudo mkinitcpio -P` again if it had started rebuilding the initramfs, so the next run tries again. It lists every file it could not restore with its backup copy. TRIM starts after the next reboot.

When no file names the disk, the installer prints this command for LUKS2 disks. Replace `<name>` with the mapping name of the disk, for example `root`. The command asks for the disk passphrase:

```bash
sudo cryptsetup --allow-discards --persistent refresh <name>
```

After the reboot, `lsblk --discard` shows a non-zero `DISC-MAX` for the encrypted disk.

To undo, restore the `.bak` copy, run the same rebuild command and reboot. For the `cryptsetup` method, run the command again without `--allow-discards`. Run `sudo systemctl disable fstrim.timer` to stop the weekly trim.

### 6. Shell Setup

`fzf-tab` comes from the `shell-extras` group in `packages/extras.txt`; no manual plugin clone is needed. The installer asks once to make Zsh your login shell and waits for your answer; the default is No. If you decline, later runs keep your current shell.

```bash
chsh -s /usr/bin/zsh
```

### 7. Optional Networking

The default extras include UFW, Cloudflare WARP, and Stealth dependencies. The installer asks before configuring the firewall, connecting WARP, or installing the Stealth backend and service.

#### Firewall (ufw)

Standard desktop defaults: deny incoming and forwarded traffic, allow outgoing, allow loopback.

```bash
sudo ufw default deny incoming
sudo ufw default allow outgoing
sudo ufw default deny routed
sudo ufw allow in on lo
sudo ufw allow out on lo
sudo ufw logging low
sudo ufw --force enable
sudo systemctl enable ufw.service
```

For hotspot sharing, the installer also opens DHCP and DNS and forwards traffic from hotspot clients, which NetworkManager addresses in `10.42.0.0/16`, on each Wi-Fi device that can run an access point (`nmcli -g WIFI-PROPERTIES.AP device show <device>` prints `yes`). Replies reach the clients through ufw's connection tracking. Replace `wlan0` with your device:

```bash
sudo ufw allow in on wlan0 to any port 67 proto udp comment 'Hype hotspot DHCP'
sudo ufw allow in on wlan0 to any port 53 proto udp comment 'Hype hotspot DNS'
sudo ufw allow in on wlan0 to any port 53 proto tcp comment 'Hype hotspot DNS'
sudo ufw route allow in on wlan0 from 10.42.0.0/16 comment 'Hype hotspot sharing'
```

Nothing listens on those ports outside hotspot mode. Docker adds its own forwarding rules for its containers. A rerun also changes an older `allow routed` default to `deny routed`, so forwarding that you set up yourself, such as libvirt, podman, WireGuard or Tailscale, needs its own `sudo ufw route allow` rule.

Verify:

```bash
sudo ufw status verbose
```

Disable later with `sudo ufw disable`. Apart from the hotspot rules, the installer opens no port. If you need SSH, add `sudo ufw allow ssh` yourself.

#### Cloudflare WARP

The `cloudflare-warp-bin` AUR package ships a system service (`warp-svc`) and a user CLI (`warp-cli`). DoH (DNS-over-HTTPS) is the safe default; full WARP is a VPN tunnel. The installer waits for the daemon's CLI socket before registering. If optional WARP setup fails, it shows the error and continues installation. A failed registration or mode change stops WARP setup before connecting.

```bash
sudo systemctl enable --now warp-svc

warp-cli --accept-tos registration new

warp-cli --accept-tos mode doh

warp-cli --accept-tos connect
warp-cli --accept-tos status
```

Disconnect anytime with `warp-cli disconnect`. Inspect logs with `journalctl -u warp-svc`. The installer adds `/etc/systemd/system/warp-svc.service.d/60-hype-niri.conf`, which keeps warp-svc's DEBUG and `NewNeighbour` lines out of the journal; WARP keeps its own logs in `/var/log/cloudflare-warp/`. Adding the filter restarts a running `warp-svc` once, which briefly drops the connection.

When `warp` is selected, Waybar shows WARP's native tray icon while its desktop app is running.

#### Stealth Tor routing

Select the `stealth` group to install its packages. The installer then asks before building the backend and installing the system service. It stages the backend in a temporary folder and keeps only the command file, `~/.local/share/stealth/stealth.zsh`. Run `stealth-start` when you want to activate routing. For a manual install from this repository:

```bash
sudo pacman -S --needed tor nftables polkit
cargo build --release --locked -p hype-desktop --bin stealth -p hype-install --bin hype-install
STAGE="$(mktemp -d)"
cp system/stealth/stealth.service system/stealth/stealth.nft system/stealth/stealth.sudoers \
    system/stealth/torrc.conf system/stealth/tor-waybar.conf "$STAGE/"
install -m 755 target/release/stealth "$STAGE/stealth"
sudo ./target/release/hype-install --install-stealth "$STAGE"
rm -r "$STAGE"
mkdir -p ~/.local/share/stealth
cp config/zsh/stealth.zsh ~/.local/share/stealth/
```

Open a new Zsh terminal after installing. The commands are `stealth-start`, `stealth-status`, and `stealth-stop`; they call `hype-control stealth start|status|stop`, which requests elevation through Polkit and uses the native privileged backend. If you use your own `.zshrc`, source `~/.local/share/stealth/stealth.zsh` from it. The direct commands `sudo stealth start`, `sudo stealth status`, and `sudo stealth stop` also work; a direct start leaves the systemd service inactive even while routing is active. The Rust installer adds `/etc/sudoers.d/stealth` to disable sudo's pseudo-terminal for these commands, avoiding reproduced PTY teardown hangs when output cannot drain. A historical report of 100% CPU after terminal closure remains unconfirmed. When upgrading an earlier installation, stop its routing service first; the installer migrates its inactive system files.

While Stealth is active, a green Stealth icon appears beside the Wi-Fi and Bluetooth icons in Waybar's tray pill. It disappears after Stealth or Tor stops; the installer adds `/etc/systemd/system/tor.service.d/stealth.conf` so Tor refreshes the icon when it starts, stops or fails.

This version requires a NetworkManager-managed Wi-Fi or Ethernet default IPv4 route and a Tor service account. The `stealth` group includes `tor`, `nftables`, and `polkit`. While active, host IPv4 TCP and DNS go through Tor; IPv6, other UDP, ICMP, and forwarded/container traffic are blocked. Tor's relay connections and DHCP still use the selected physical connection. Wi-Fi mode temporarily spoofs the MAC address and reconnects; Ethernet mode keeps its existing connection and MAC. If the original Wi-Fi profile reconnects while Stealth is active, for example after suspend, a runtime NetworkManager default gives it a random MAC address, no DHCP hostname and a MAC-based DHCP client ID; settings in the profile itself or in a named `[connection-*]` section under `/etc/NetworkManager` take precedence over that default. If startup fails after the firewall is installed, run `stealth-stop` to recover it. Stealth keeps its firewall through a soft reboot (`systemctl soft-reboot`); run `stealth-stop` afterwards to restore networking. Stealth is not a full IP VPN.

### NVIDIA drivers

The installer detects NVIDIA GPUs after installing packages and picks a driver by PCI device ID:

| Device ID            | Generation                                | Result                                                    |
| -------------------- | ----------------------------------------- | --------------------------------------------------------- |
| `0x1E00` and above   | Turing and newer (GTX 16, RTX 20 onwards) | `nvidia-open-dkms`, `nvidia-utils`, `libva-nvidia-driver` |
| `0x1340` to `0x1DFF` | Maxwell, Pascal, Volta                    | `nvidia-580xx-dkms`, `nvidia-580xx-utils` (AUR)           |
| Below `0x1340`       | Kepler and older                          | Keeps the open-source `nouveau` driver                    |

The 580xx path has not been tested on real hardware.

This is the `hardware-nvidia` extra, ticked by default on a new install. Untick it to manage the driver yourself. `hype update` keeps your saved choice, so an existing install only gets it once you tick it in the update checklist or run `--phase nvidia` (below).

It changes nothing, and says why, when:

- an NVIDIA driver is already installed (including one from NVIDIA's `.run` installer);
- Secure Boot is on, because the driver would be unsigned and fail to load;
- the GPUs need different drivers;
- an installed kernel has no available headers package, or was not installed by pacman.

An installed driver is still checked. If it is `nvidia-open` on a Maxwell, Pascal or Volta GPU, or its DKMS module is not built for every kernel, the installer says **do not reboot** and prints the fix.

It installs headers for every installed kernel, then checks with `dkms status` that the module was built for each one and rebuilds the initramfs. If either fails, it removes exactly the packages and power files it added and the desktop install continues. Ctrl+C, Ctrl+Z, hangup and termination wait from the driver install until it is verified or undone, so an interrupt cannot leave the system half-installed. They take effect once the result is shown. The step's log is kept in `~/.local/state/hype-niri/`.

On a hybrid laptop, where another GPU drives the display:

- Turing GPUs (`0x1E00` to `0x21FF`) get `/etc/modprobe.d/nvidia-pm.conf` and `/etc/udev/rules.d/80-nvidia-pm.rules` from `system/nvidia/`, so the GPU powers off when idle. Existing files with those names are left alone. Ampere and newer do this by default.
- Maxwell, Pascal and Volta GPUs cannot power off with the NVIDIA driver, so battery life is shorter. The summary prints the command to go back to `nouveau`.

When it installs the driver or finds one present, the installer also writes the [niri VRAM profile](https://niri-wm.github.io/niri/Nvidia.html) to `/etc/nvidia/nvidia-application-profiles-rc.d/`. Without it, niri can hold about 1 GiB of VRAM instead of about 100 MiB. The file has no effect without the NVIDIA driver.

`tests/nvidia-sim.sh` runs this step in a throwaway Docker container against real Arch packages and a real DKMS build, using fake or real GPU IDs.

Run only this step with:

```bash
./target/release/hype-install --source "$PWD" --phase nvidia
```

If the installer says **do not reboot**, run the command it prints. In general, recovery is:

```bash
sudo pacman -Rn <packages it added>
sudo mkinitcpio -P
```

### 8. Reboot Your System

Reboot to apply system changes, including the login-manager switch if you selected it:

```bash
reboot
```

> [!NOTE]
> Select **Niri** in your display manager before logging in.

---

## Updating

To update from any directory, run:

```bash
hype update
```

Before it opens, `hype` pulls `~/hype-niri/source` and rebuilds itself, so every run uses the latest installer.

Installations made before the repository layout change must refresh the `hype` command once before a desktop update. Run `curl -fsSL https://raw.githubusercontent.com/Dijo-404/hype_niri/main/install.sh | bash -s -- --setup-cli`, then `hype update`. Existing Hype launchers keep working. Package-only updates are not affected. Release v1.3.0 removes the shell-era compatibility shims: the `*.sh` script links and their command names, the `auto-power-profile.sh` transition script, the wlogout exit in the power menu, the old Caffeine holder scan, the swayidle and `wl-paste` watcher hand-off and the cliphist history import.

Choose **Update packages only** for a full Arch and AUR upgrade. Press Enter to review and Enter to start. Enter your sudo password in the popup; `pacman` and `yay` then run in the installer window with their default answers.

Choose **Update packages and Hype Niri** to refresh the GitHub `main` checkout, review your saved extras, and apply the desktop files. The installer requires a backup before replacing existing user configurations and validates staged Niri files before publishing them. It replaces `~/.config/niri`, `waybar`, `alacritty`, `mako` and `fastfetch` with the repository versions, keeping only the saved Niri `outputs.kdl` and `opacity.kdl`. Files you added to `~/.config/hypr` or `~/.config/scripts` stay in place. Other files you added to the replaced directories remain only in the backup. The installer keeps the oldest backup and the two newest, so copy anything you need out of a backup before it is removed. A completed install or desktop update also refreshes the installed `hype` command. If that refresh fails, the installer shows a warning and the desktop changes stay applied. Package installation uses `--needed` to avoid reinstalling current versions. Existing wallpapers are preserved.

Choose **Update Hype Flow only** to build the latest Hype Flow from its GitHub `main` branch and run its setup again. Hype Flow must already be installed. This option does not ask for a password and does not change packages or desktop configs. If Hype Flow was running, log out and back in to start the new version. The TUI menu offers this option; `--plain` does not.

To run the package managers directly:

```bash
sudo pacman -Syu
yay -Syu --aur
```

---

## Post-Install Steps

- **Powerlevel10k Prompt**: The `shell-extras` group installs Powerlevel10k. Run `p10k configure` in your terminal to customize the supplied theme.
- **Learn the Controls**: Check out [keys.md](keys.md) to learn how to navigate the Niri compositor.
- **User Directories**: The installer sets the XDG user directories to lowercase names (`~/desktop`, `~/documents`, `~/downloads`, `~/music`, `~/pictures`, `~/projects`, `~/public`, `~/templates`, `~/videos`). Existing capitalised folders are renamed when the lowercase folder does not exist yet.
- **Wallpapers**: The native wallpaper controller looks inside `~/pictures/wallpapers/`. Use `Super+Shift+W` to select one; the selected wallpaper is saved in `~/.local/state/niri/current_wallpaper` and restored after lock, sleep, reboot, and shutdown.
- **Lock Screen**: `Super+L` locks via hyprlock. It reads `~/.local/state/niri/lock_wallpaper`, a lock-sized copy of the saved wallpaper with the same framing.
- **Firewall / WARP / Stealth**: If you skipped step 7, use the relevant commands above later. Stealth remains off until `stealth-start`.

## Troubleshooting

### xwayland-satellite fails to download

`xwayland-satellite` is an official Arch `extra` package. If pacman or yay reports a download error for it, the package name is not the problem; refresh mirrors, refresh your system package database, and retry:

```bash
sudo reflector --protocol https --latest 30 --sort rate --save /etc/pacman.d/mirrorlist
sudo pacman -Syu
sudo pacman -S --needed xwayland-satellite
```

If `reflector` is not installed, rerun `./install.sh` and allow the mirror refresh step. Niri starts `xwayland-satellite` automatically when it is installed and available in `PATH`, so it does not need a manual `spawn-at-startup` entry.

### Can't access a Windows partition from Linux (dual-boot)

If your Windows partition doesn't appear in Nautilus, or appears but won't open / mounts read-only:

**1. Install the prerequisites** (the extra filesystem tools belong to `compatibility`):

```bash
yay -S --needed ntfs-3g gvfs udisks2 lvm2 libblockdev-lvm
```

- `ntfs-3g` — NTFS driver. Even though the kernel has `ntfs3` built-in, ntfs-3g handles Fast Startup detection cleanly.
- `gvfs` — lets Nautilus mount partitions on click.
- `udisks2` — the mount daemon Nautilus talks to.
- `lvm2` and `libblockdev-lvm` — let encrypted LUKS drives reveal and mount LVM-backed filesystems.

The `Super+U` keybinding runs `~/.config/scripts/hype-control open-drives` before opening Nautilus. It mounts ordinary volumes, falls back to read-only for dirty Windows NTFS volumes, asks for the passphrase of locked encrypted drives, mounts inner filesystems, and creates friendly links under `~/drives`.

**2. Disable Windows Fast Startup** (this is the cause ~90% of the time).

Fast Startup leaves the Windows NTFS partition hibernated on shutdown, and Linux refuses to mount it writable to protect the filesystem. In Windows:

`Control Panel → Power Options → "Choose what the power buttons do" → "Change settings that are currently unavailable"` → **uncheck "Turn on fast startup"** → Save. Then shut Windows down fully (Shift+Restart → Power off) and boot back into Linux.

**3. Mount it.**

Open Nautilus, click "Other Locations", and click the Windows partition — it should mount and open. Or from the terminal:

```bash
lsblk -f

sudo mkdir -p /mnt/windows
sudo mount -t ntfs3 /dev/nvme0n1pX /mnt/windows
```

If `mount` reports `falling back to read-only`, Fast Startup is still on or Windows was not shut down cleanly — boot back into Windows, fully shut down, retry.

### Want it auto-mounted on every boot?

Add it to `/etc/fstab`. Get the UUID first:

```bash
sudo blkid /dev/nvme0n1pX
```

Then append to `/etc/fstab`:

```
UUID=XXXXXXXX-XXXX  /mnt/windows  ntfs3  defaults,nofail,uid=1000,gid=1000,umask=022  0  0
```

`nofail` is critical — it keeps the system bootable if the Windows partition ever vanishes or is unmountable.

---

## Documentation Links

- [Keybindings Reference](keys.md)
- [Zsh Aliases](aliases.md)
