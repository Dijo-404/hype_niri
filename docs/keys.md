# Niri Keybindings

These are the primary default keybindings for the Hype Niri environment.

> [!NOTE]  
> The "Super" key refers to the Windows, Command, or Meta key on your keyboard.

## Window Management

| Keybinding                           | Action                         | Description                                                                                |
| :----------------------------------- | :----------------------------- | :----------------------------------------------------------------------------------------- |
| `Super + Q`                          | `close-window`                 | Close active window                                                                        |
| `Ctrl + Q`                           | `close-window`                 | Close active window                                                                        |
| `Alt + F4`                           | `close-window`                 | Close active window                                                                        |
| `Super + Shift + Delete`             | `power-menu`                   | Toggle the power menu (lock, sleep, logout, shutdown, reboot)                              |
| `Super + Delete`                     | `quit`                         | Exit Niri completely                                                                       |
| `Super + W`                          | `toggle-column-tabbed-display` | Toggle tabbed column view                                                                  |
| `Super + Shift + S`                  | `opacity-toggle`               | Toggle window transparency (95%/90% or fully opaque)                                       |
| `Super + Shift + F`                  | `fullscreen-window`            | Toggle fullscreen for the focused window                                                   |
| `Super + F`                          | `maximize-column`              | Maximize the current column                                                                |
| `Super + O`                          | `toggle-overview`              | Toggle window overview                                                                     |
| `Super + Space`                      | `toggle-window-floating`       | Toggle floating mode for a window                                                          |
| `Super + Shift + Space`              | `switch-focus`                 | Switch focus between floating/tiling                                                       |
| `Super + L`                          | `lock-dim`                     | Lock the screen, then power off monitors after 30s (any input wakes them)                  |
| Hold `Super`, double-press `Copilot` | `copilot-shortcut`             | Lock and turn off displays; repeat to show the password prompt. Applications keep running. |

## Focus & Navigation

| Keybinding        | Action         | Description                                            |
| :---------------- | :------------- | :----------------------------------------------------- |
| `Super + ←` / `→` | `focus-column` | Focus left/right column                                |
| `Super + ↑` / `↓` | `focus-window` | Focus up/down window within a column                   |
| `Alt + Tab`       | `next-window`  | Switch to a recently used window; add Shift to go back |

## Resize

| Keybinding                | Action                   | Description                    |
| :------------------------ | :----------------------- | :----------------------------- |
| `Super + Ctrl + ←` / `→`  | `set-column-width ±30`   | Resize column width coarsely   |
| `Super + Ctrl + ↑` / `↓`  | `set-window-height ±30`  | Resize window height coarsely  |
| `Super + -` / `=`         | `set-column-width ±10%`  | Adjust column width precisely  |
| `Super + Shift + -` / `=` | `set-window-height ±10%` | Adjust window height precisely |

## Move Window / Column

| Keybinding              | Action        | Description                       |
| :---------------------- | :------------ | :-------------------------------- |
| `Alt + Shift + ←` / `→` | `move-column` | Move entire column left/right     |
| `Alt + Shift + ↑` / `↓` | `move-window` | Move window up/down within column |

## Column Management

| Keybinding          | Action                 | Description                              |
| :------------------ | :--------------------- | :--------------------------------------- |
| `Super + R`         | `switch-preset-width`  | Cycle through preset column widths       |
| `Super + Shift + R` | `switch-preset-height` | Cycle through preset window heights      |
| `Super + Ctrl + R`  | `reset-window-height`  | Reset window to default height           |
| `Super + Ctrl + F`  | `expand-column`        | Expand column to consume available width |
| `Super + Shift + C` | `center-column`        | Center the active column on screen       |
| `Super + [`         | `consume/expel-left`   | Consume or expel window to the left      |
| `Super + ]`         | `consume/expel-right`  | Consume or expel window to the right     |
| `Super + ,`         | `consume-window`       | Consume window into current column       |

## Applications & Launchers

| Keybinding           | Action                  | Description                                                        |
| :------------------- | :---------------------- | :----------------------------------------------------------------- |
| `Super + T`          | `alacritty`             | Launch Terminal                                                    |
| `Super + E`          | `nautilus`              | Launch File Manager                                                |
| `Super + Shift + D`  | `monitor-refresh`       | Toggle monitor settings and save refresh-rate defaults             |
| `Super + U`          | `open-drives`           | Mount/unlock known external/secondary drives, then launch Nautilus |
| `Super + C`          | `launch-default neovim` | Open Neovim in Alacritty, or use the default text editor           |
| `Super + Copilot`    | `copilot-shortcut`      | Open VS Code after a 400ms double-press window                     |
| `Super + B`          | `launch-default brave`  | Open Brave, or use the default browser                             |
| `Ctrl + Shift + Esc` | `launch-default htop`   | Open htop in Alacritty, or choose an installed system monitor      |
| `Super + A`          | `app-launcher`          | Toggle the native application picker                               |
| `Super + Tab`        | `toggle-overview`       | Open Window Overview                                               |
| `Super + .`          | `emoji`                 | Toggle the native emoji picker                                     |
| `Super + V`          | `clipboard pick`        | Toggle native clipboard history                                    |

In Power, press `L` to lock, `S` to sleep, `E` to log out, `P` to shut down, or `R` to reboot. Escape closes the Bluetooth Manager and Blueman pop-up messages. In pickers, `Ctrl+N` and `Ctrl+P` move the selection, `Ctrl+Y` confirms it, and `Ctrl+G` closes the picker.

For the Copilot shortcuts, hold Super and press Copilot once to open VS Code, or twice within 400ms to lock and turn off the displays without opening the editor. A single press uses the default text editor if VS Code is unavailable. Ordinary keyboard and mouse input leaves the displays off. Repeat Super + double Copilot to show Hyprlock's password prompt, then enter your Linux account password (normally the same password used by sudo) to unlock the desktop. A single press while locked does nothing.

This mode temporarily disables the enabled outputs, waits one second, then starts Hyprlock while the displays are off. It restores the outputs on the next double press; monitor modes and scales in the configuration remain unchanged. The native controller confirms Niri's session lock through logind before restoring outputs. If locking fails, it keeps the displays off and allows another double press to retry.

Sleep takes priority over this mode: after lid-close suspend or another system sleep, resume restores the saved displays and shows Hyprlock automatically. Your password is still required; another Copilot shortcut is unnecessary. Ordinary idle activity continues to leave the manual blackout in effect.

Press Copilot alone on keyboards that send `Super+Shift+F23` or `XF86Assistant`. `Super+XF86Assistant` is also supported.

With xkeyboard-config 2.49, the F23 key's base symbol is `XF86TouchpadOff` and Super+Shift produces `XF86Assistant`. Both symbols are bound with Super+Shift. Terminal editors such as Neovim open through `xdg-terminal-exec`.

## Audio & Brightness

| Keybinding             | Action            | Description                          |
| :--------------------- | :---------------- | :----------------------------------- |
| `F10` / `Mute`         | `volume mute`     | Toggle Audio Mute                    |
| `F11` / `Vol Down`     | `volume down`     | Decrease Volume                      |
| `F12` / `Vol Up`       | `volume up`       | Increase Volume                      |
| `Mic Mute`             | `mic mute`        | Toggle Microphone Mute               |
| `Bright Down`          | `brightness down` | Decrease Screen Brightness           |
| `Bright Up`            | `brightness up`   | Increase Screen Brightness           |
| `Play/Pause/Next/Prev` | `media`           | Control media playback through MPRIS |

## Workspaces & Monitors

| Keybinding                  | Action              | Description                       |
| :-------------------------- | :------------------ | :-------------------------------- |
| `Super + 1-0`               | `focus-workspace`   | Switch to workspace 1-10          |
| `Super + Shift + 1-0`       | `move-to-workspace` | Move window to workspace 1-10     |
| `Super + PageDown/Up`       | `focus-workspace`   | Navigate workspaces up/down       |
| `Super + Scroll`            | `focus-workspace`   | Scroll through workspaces         |
| `Super + Shift + ←/→`       | `focus-monitor`     | Focus left/right monitor          |
| `Super + Shift + Alt + ←/→` | `move-to-monitor`   | Move column to left/right monitor |

## Screenshots & Pickers

| Keybinding          | Action              | Description                   |
| :------------------ | :------------------ | :---------------------------- |
| `Print`             | `screenshot`        | Interactive region screenshot |
| `Ctrl + Print`      | `screenshot-screen` | Screenshot entire screen      |
| `Alt + Print`       | `screenshot-window` | Screenshot active window      |
| `Super + Shift + P` | `hyprpicker`        | Interactive color picker      |

## Miscellaneous

| Keybinding              | Action                   | Description                                                  |
| :---------------------- | :----------------------- | :----------------------------------------------------------- |
| `Super + Alt + ←` / `→` | `wallpaper random`       | Switch to a random wallpaper                                 |
| `Super + Shift + W`     | `wallpaper select`       | Toggle wallpaper selector with image previews                |
| `Super + Shift + H`     | `hotspot menu`           | Toggle hotspot controls, credentials, password, and settings |
| `Super + N`             | `hype-notch --toggle`    | Pin or close the notch (search, weather, media, timers)      |
| `Super + M`             | `power-profile cycle`    | Cycle Performance, Balanced, and Power Saver when supported  |
| `Alt + Space`           | `Hype Flow`              | Start dictation, then press again to transcribe and paste    |
| `Super + Ctrl + Esc`    | `Hype Flow`              | Cancel the current dictation                                 |
| `Super + Alt + ↑`       | `start-waybar --restart` | Show or restart Waybar                                       |
| `Super + Alt + ↓`       | `stop-waybar`            | Hide Waybar                                                  |
| `Super + Alt + R`       | `reload-desktop`         | Restart the bar, notch, wallpaper and background services    |
| `Super + Esc`           | `inhibit-shortcuts`      | Toggle Niri keyboard shortcut override                       |
| `Power Button`          | `suspend-now`            | Lock the session and suspend with Caffeine unchanged         |
