#!/usr/bin/env python3
"""Exercise native desktop launchers in a shared private PID namespace."""

import fcntl
import json
import os
import re
import shutil
import signal
import socket
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from fixture import RuntimeFixture

SESSION = {"WAYLAND_DISPLAY": "wayland-test"}


class RuntimeTests(RuntimeFixture):
    def waybar_fixture(self):
        config = self.home / ".config/waybar/config.jsonc"
        config.parent.mkdir()
        config.write_text('// Waybar accepts JSONC.\n{"modules-left": ["clock"],}\n')
        return config

    def test_hypridle_leaves_resume_to_sleep_watcher(self):
        hooks = {"after_sleep_cmd": [], "on-resume": []}
        for line in (self.repo / "config/hypr/hypridle.conf").read_text().splitlines():
            key, separator, value = line.partition("=")
            if separator and key.strip() in hooks:
                hooks[key.strip()].append(value.strip())
        self.assertEqual(hooks["after_sleep_cmd"], [])
        self.assertEqual(hooks["on-resume"], ["niri msg action power-on-monitors"])

    def test_fullscreen_toggle_does_not_hide_bars_on_other_outputs(self):
        self.control("fullscreen-toggle")
        self.assertEqual(self.niri_actions(), [{"FullscreenWindow": {"id": None}}])

    def test_idle_start_imports_once_then_starts_idle_and_watchers(self):
        self.mock(
            "dbus-update-activation-environment",
            'printf "env %s\n" "$*" >> "$FIXTURE_LOG"',
        )
        self.mock(
            "systemctl",
            'printf "systemctl %s\n" "$*" >> "$FIXTURE_LOG"\n'
            '[[ $3 != hypridle.service ]] || exit "${FIXTURE_RESTART_STATUS:-0}"',
        )
        self.mock("hypridle", 'printf "hypridle\n" >> "$FIXTURE_LOG"')
        names = "WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE XDG_SESSION_ID NIRI_SOCKET"
        session = dict.fromkeys(names.split(), "fixture")
        imported = f"env --systemd {names}"
        watchers = [
            "systemctl --user start hype-sleep-watch.service",
            "systemctl --user start hype-clipboard-watch.service",
        ]
        self.control("start-watchers", extra_env=session)
        self.assertEqual(self.take_lines(self.log), [imported, *watchers])
        self.control("start-idle", extra_env=session)
        expected = [imported, "systemctl --user start hypridle.service", *watchers]
        self.assertEqual(self.take_lines(self.log), expected)
        self.control("start-idle", extra_env=session | {"FIXTURE_RESTART_STATUS": "1"})
        self.assertEqual(self.take_lines(self.log), [*expected, "hypridle"])

    def test_legacy_dispatch_accepts_installer_transition_symlink(self):
        (self.root / "fullscreen-toggle.sh").symlink_to(self.binary)
        self.isolated('exec "$FIXTURE_ROOT/fullscreen-toggle.sh"')
        self.assertEqual(self.niri_actions(), [{"FullscreenWindow": {"id": None}}])

    def test_legacy_waybar_power_menu_action_still_routes_to_niri(self):
        (self.root / "power-menu-action.sh").symlink_to(self.binary)
        self.isolated('exec "$FIXTURE_ROOT/power-menu-action.sh" logout')
        self.assertEqual(self.niri_actions(), [{"Quit": {"skip_confirmation": True}}])

    def test_installer_sleep_hook_survives_until_watcher_is_ready(self):
        scripts = self.home / ".config/scripts"
        scripts.mkdir(parents=True)
        (scripts / "hype-control").symlink_to(self.binary)
        hook = scripts / "prepare-sleep.sh"
        hook.symlink_to("hype-control")
        self.mock("dbus-update-activation-environment", "")
        self.mock(
            "systemctl",
            'printf "%s\n" "$*" >> "$FIXTURE_LOG"\n'
            'case "$2" in\n'
            '  start) [[ $3 != hype-sleep-watch.service || ! -e "$FIXTURE_ROOT/unready" ]] ;;\n'
            '  show) printf "1\n" ;;\n'
            "esac",
        )
        unready = self.root / "unready"
        unready.touch()
        self.control("start-watchers", status=1)
        self.assertTrue(hook.is_symlink())
        unready.unlink()
        self.control("start-watchers")
        self.assertTrue(hook.is_symlink())
        self.assertIn("--user start hype-sleep-watch.service", self.log.read_text())

    def test_legacy_caffeine_status_and_toggle_release_the_real_inhibitor(self):
        for utility in ("systemd-inhibit", "bash"):
            target = shutil.which(utility)
            self.assertIsNotNone(target)
            (self.bin / utility).symlink_to(target)
        scripts = self.home / ".config/scripts"
        scripts.mkdir(parents=True)
        (scripts / "caffeine-control.sh").write_text(
            '[[ $1 == hold ]]\nprintf "%s\n" "$$" > "$2"\nexec sleep infinity\n'
        )
        with ThreadPoolExecutor(max_workers=1) as worker:
            running = worker.submit(
                self.isolated,
                'ready="$XDG_RUNTIME_DIR/caffeine-ready.legacy"\n'
                'systemd-inhibit --what=idle --who="Caffeine Mode" '
                '--why="User requested stay awake" --mode=block -- bash '
                '"$HOME/.config/scripts/caffeine-control.sh" hold "$ready" &\n'
                "holder=$!\n"
                'printf "%s\n" "$holder" > "$XDG_RUNTIME_DIR/caffeine_pid"\n'
                'wait_for "$ready"\n'
                'touch "$XDG_RUNTIME_DIR/caffeine_state"\n'
                'checked="$XDG_RUNTIME_DIR/caffeine-legacy-checked"\n'
                "control caffeine status\n"
                '[[ -e "$XDG_RUNTIME_DIR/caffeine_pid" && ! -e "$checked" ]]\n'
                'rm "$XDG_RUNTIME_DIR/caffeine_pid" "$XDG_RUNTIME_DIR/caffeine_state"\n'
                "control caffeine status\n"
                "control caffeine toggle\n"
                '[[ ! -e "$XDG_RUNTIME_DIR/caffeine_pid" ]]\n'
                'wait "$holder" || :\n'
                "control caffeine status\n"
                '[[ -e "$checked" ]]\n'
                'ready="$XDG_RUNTIME_DIR/caffeine-ready.later"\n'
                'systemd-inhibit --what=idle --who="Caffeine Mode" '
                '--why="User requested stay awake" --mode=block -- bash '
                '"$HOME/.config/scripts/caffeine-control.sh" hold "$ready" &\n'
                "holder=$!\n"
                'wait_for "$ready"\n'
                "control caffeine status\n"
                'kill "$holder"\n'
                'wait "$holder" || :',
            )
            kind, reader = self.bus.inhibitors.get(timeout=3)
            with reader:
                self.assertEqual(kind, "idle")
                reader.settimeout(3)
                self.assertEqual(reader.recv(1), b"")
            result = running.result(timeout=4)
        self.assertEqual(
            [json.loads(line)["class"] for line in result.stdout.splitlines()],
            ["activated", "activated", "deactivated", "deactivated", "deactivated"],
        )

    def test_status_binary_reports_and_stops_holder_started_by_hype_control(self):
        with ThreadPoolExecutor(max_workers=1) as worker:
            running = worker.submit(
                self.isolated,
                'status() { "${HYPE_CONTROL_FIXTURE%/*}/hype-status" "$@"; }\n'
                "control caffeine hold old-holder &\n"
                "holder=$!\n"
                'wait_for "$XDG_RUNTIME_DIR/caffeine-ready.old-holder"\n'
                'printf old-holder > "$XDG_RUNTIME_DIR/caffeine_state"\n'
                "status caffeine\n"
                "status caffeine stop\n"
                'wait "$holder"',
            )
            kind, reader = self.bus.inhibitors.get(timeout=3)
            with reader:
                self.assertEqual(kind, "idle")
                reader.settimeout(3)
                self.assertEqual(reader.recv(1), b"")
            result = running.result(timeout=4)
        self.assertEqual(json.loads(result.stdout)["class"], "activated")

    @staticmethod
    def opened_elsewhere(path):
        for fd in Path("/proc").glob("[0-9]*/fd/*"):
            if fd.parts[2] == str(os.getpid()):
                continue
            try:
                if os.readlink(fd) == str(path):
                    return True
            except OSError:
                continue
        return False

    def test_volume_waits_for_inflight_update(self):
        path = self.runtime / "hype-volume-control.lock"
        pulse = socket.socket(socket.AF_UNIX)
        self.addCleanup(pulse.close)
        pulse.bind(str(self.root / "pulse"))
        pulse.listen()
        with ThreadPoolExecutor(max_workers=1) as worker:
            with path.open("w") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                running = worker.submit(
                    self.control,
                    "volume",
                    "up",
                    extra_env={"PULSE_SERVER": f"unix:{self.root}/pulse"},
                )
                deadline = time.monotonic() + 5
                while not self.opened_elsewhere(path):
                    self.assertFalse(running.done())
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.01)
                with self.assertRaises(TimeoutError):
                    running.result(timeout=0.25)
                pulse.setblocking(False)
                with self.assertRaises(BlockingIOError):
                    pulse.accept()
            pulse.settimeout(5)
            pulse.accept()[0].close()
            self.assertNotIn("still running", running.result(timeout=5).stderr)

    def test_audio_rejects_unknown_actions(self):
        for args in (("volume", "bogus"), ("mic", "up")):
            failed = self.control(
                *args,
                status=1,
                extra_env={"PULSE_SERVER": f"unix:{self.root}/absent-pulse"},
            )
            self.assertIn("Usage", failed.stderr)

    def test_wallpaper_ensure_does_not_wait_for_a_running_change(self):
        with (self.runtime / "hype-wallpaper.lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            began = time.monotonic()
            self.control("wallpaper", "ensure")
        self.assertLess(time.monotonic() - began, 1)

    def test_wallpaper_ensure_uses_wallpaper_dir_without_home(self):
        wallpapers = self.root / "wallpapers"
        wallpapers.mkdir()
        image = wallpapers / "first.png"
        image.write_bytes(b"image")
        self.isolated(
            "unset HOME\ncontrol wallpaper ensure",
            extra_env={"WALLPAPER_DIR": str(wallpapers)},
        )
        state = self.home / ".local/state/niri"
        for link in ("current_wallpaper", "lock_wallpaper"):
            self.assertEqual((state / link).resolve(), image.resolve())

    def test_stealth_changes_refresh_waybar_after_the_root_helper(self):
        self.mock("pkexec", 'exec "$@"')
        self.mock("stealth", 'printf "helper %s\\n" "$1" >> "$FIXTURE_LOG"')
        self.mock(
            "waybar",
            'trap \'printf "refresh\\n" >> "$FIXTURE_LOG"; '
            'touch "$FIXTURE_ROOT/refreshed"\' RTMIN+18\n'
            'touch "$FIXTURE_ROOT/waybar.pid"\n'
            "while :; do sleep 0.01; done",
        )
        self.isolated(
            "waybar & bar=$!\n"
            'wait_for "$FIXTURE_ROOT/waybar.pid"\n'
            "control stealth status\n"
            "control stealth start\n"
            'wait_for "$FIXTURE_ROOT/refreshed"\n'
            'kill "$bar"\n'
            'wait "$bar" || :'
        )
        self.assertEqual(
            self.log.read_text().splitlines(),
            ["helper status", "helper manage-start", "refresh"],
        )

    def test_root_refresh_signals_the_user_waybar_without_root(self):
        if not Path("/usr/bin/waybar").exists() or not 1000 <= os.getuid() < 65534:
            self.skipTest("Needs /usr/bin/waybar and a login user")
        bar = self.root / "waybar"
        shutil.copy2("/usr/bin/sleep", bar)
        end = self.launch.index("--")
        self.launch[end:end] = ["--ro-bind", str(bar), "/usr/bin/waybar"]
        result = self.isolated(
            "/usr/bin/waybar 30 & bar=$!\n"
            "for ((attempt=0; attempt<300; attempt++)); do\n"
            '    [[ $(readlink "/proc/$bar/exe") != /usr/bin/waybar ]] || break\n'
            "    sleep 0.01\n"
            "done\n"
            '"$1" refresh-waybar\n'
            'status=0; wait "$bar" || status=$?\n'
            'printf "%s\\n" "$status"',
            str(self.binary.with_name("stealth")),
        )
        bar_config = (self.repo / "config/waybar/config.jsonc").read_text()
        offset = re.search(r'"image#stealth": \{[^}]*"signal": (\d+)', bar_config)
        self.assertEqual(int(result.stdout), 128 + signal.SIGRTMIN + int(offset[1]))

    def test_waybar_keeps_single_instance_with_hotplug_capable_config(self):
        config = self.waybar_fixture()
        self.mock(
            "waybar",
            'printf "%s\n" "$*" >> "$FIXTURE_LOG"\nexec sleep 30',
        )
        self.isolated(
            "control start-waybar & first=$!\n"
            'wait_for "$FIXTURE_LOG"\n'
            "control start-waybar\n"
            'kill "$first"\n'
            'wait "$first" || :'
        )
        self.assertEqual(self.log.read_text().splitlines(), [f"--config {config}"])

    def test_waybar_stop_terminates_owned_bar_without_external_utilities(self):
        self.waybar_fixture()
        self.mock("waybar", 'touch "$FIXTURE_LOG"\nwhile :; do sleep 0.05; done')
        self.isolated(
            "control start-waybar & first=$!\n"
            'wait_for "$FIXTURE_LOG"\n'
            'control stop-waybar || { kill "$first"; wait "$first" || :; exit 41; }\n'
            'status=0; wait "$first" || status=$?\n'
            "[[ $status == 143 ]]"
        )
        self.assertEqual(self.niri_actions(), [])

    def test_waybar_passes_custom_jsonc_config_and_preserves_theme(self):
        config = self.waybar_fixture()
        custom = self.root / "custom bar.jsonc"
        config.rename(custom)
        self.mock("waybar", 'printf "%s\n" "$GTK_THEME" "$1" "$2" >> "$FIXTURE_LOG"')
        self.control(
            "start-waybar",
            extra_env={"WAYBAR_CONFIG": str(custom), "GTK_THEME": "Test"},
        )
        self.assertEqual(
            self.log.read_text().splitlines(), ["Test", "--config", str(custom)]
        )

    def test_waybar_restart_replaces_owned_waybar(self):
        config = self.waybar_fixture()
        self.mock(
            "waybar",
            'printf "%s\n" "$*" >> "$FIXTURE_LOG"\n'
            "if [[ ${FIXTURE_RESTART:-} != true ]]; then\n"
            "    while :; do sleep 0.05; done\n"
            "fi",
        )
        self.isolated(
            "control start-waybar & first=$!\n"
            'wait_for "$FIXTURE_LOG"\n'
            "FIXTURE_RESTART=true control start-waybar --restart\n"
            'wait "$first" || :'
        )
        self.assertEqual(self.log.read_text().splitlines(), [f"--config {config}"] * 2)

    def test_power_menu_cancellation_has_no_side_effects(self):
        caffeine_state = self.runtime / "caffeine_state"
        caffeine_state.write_text("fixture")
        self.gui_control("power-menu", keys=["Escape"], title="Power")
        self.assertEqual(caffeine_state.read_text(), "fixture")
        self.assertEqual(self.niri_actions(), [])
        self.assertEqual(self.bus_actions(), [])

    def test_power_menu_second_invocation_toggles_current_native_dialog(self):
        self.gui_control("power-menu", toggle=True)
        self.assertEqual(self.niri_actions(), [])
        self.assertEqual(self.bus_actions(), [])

    def test_power_menu_lock_uses_session_locker(self):
        self.mock("hyprlock", 'printf "%s\n" "$*" >> "$FIXTURE_LOG"')
        self.gui_control("power-menu", keys=["Return"])
        self.assertEqual(self.log.read_text().splitlines(), ["--grace 0"])
        self.assertEqual(self.bus_actions(), [])

    def test_power_menu_suspends_after_lock_ready_and_preserves_caffeine(self):
        self.mock(
            "hyprlock",
            'printf "%s\n" "$*" >> "$FIXTURE_LOG"\n'
            "sleep 0.1\n"
            'touch "$FIXTURE_ROOT/locked"\n'
            "while :; do sleep 0.05; done",
        )
        caffeine_state = self.runtime / "caffeine_state"
        caffeine_state.write_text("fixture")
        self.gui_control("power-menu", keys=["Down", "Return"])
        self.assertEqual(
            self.log.read_text().splitlines(),
            ["--grace 0 --immediate-render --no-fade-in"],
        )
        self.assertEqual(self.bus_actions(), [["Suspend", [True]]])
        self.assertEqual(caffeine_state.read_text(), "fixture")

    def test_power_menu_refuses_suspend_if_locker_exits_before_ready(self):
        self.mock("hyprlock", "exit 1")
        result = self.gui_control("power-menu", keys=["Down", "Return"], status=1)
        self.assertIn("before session locking was confirmed", result.stderr)
        self.assertEqual(self.bus_actions(), [])

    def test_power_menu_logout_shutdown_and_reboot_stop_caffeine_first(self):
        caffeine_state = self.runtime / "caffeine_state"
        for choice, niri, bus in [
            ("2", [{"Quit": {"skip_confirmation": True}}], []),
            ("3", [], [["PowerOff", [True]]]),
            ("4", [], [["Reboot", [True]]]),
        ]:
            with self.subTest(choice=choice):
                caffeine_state.write_text("fixture")
                self.gui_control("power-menu", keys=["Down"] * int(choice) + ["Return"])
                self.assertFalse(caffeine_state.exists())
                self.assertEqual(self.niri_actions(), niri)
                self.assertEqual(self.bus_actions(), bus)

    def optional_groups(self, groups):
        config = self.home / ".config/hype-niri/optional-groups"
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text("\n".join(groups) + "\n")

    def started_applets(self, expected):
        for name in ("nm-applet", "blueman-applet", "warp-taskbar"):
            self.mock(
                name,
                'printf "%s\\n" "${0##*/}" >> "$FIXTURE_LOG"\n'
                'touch "$FIXTURE_ROOT/${0##*/}.started"',
            )
        self.isolated(
            "control start-tray-applets\n"
            + "".join(f'wait_for "$FIXTURE_ROOT/{name}.started"\n' for name in expected)
        )
        self.assertCountEqual(
            [path.name for path in self.runtime.glob("hype-tray-*.lock")],
            [
                "hype-tray-applets.lock",
                *(f"hype-tray-{name}.lock" for name in expected),
            ],
        )
        return self.log.read_text().splitlines()

    def test_tray_launcher_defaults_to_network_only(self):
        self.assertEqual(self.started_applets(["nm-applet"]), ["nm-applet"])

    def test_tray_launcher_only_enables_selected_bluetooth_integration(self):
        self.optional_groups(["bluetooth"])
        self.assertCountEqual(
            self.started_applets(["nm-applet", "blueman-applet"]),
            ["nm-applet", "blueman-applet"],
        )

    def test_tray_launcher_keeps_background_instances_without_process_discovery(self):
        self.optional_groups(["warp"])
        for applet in ("nm-applet", "warp-taskbar"):
            self.mock(
                applet,
                'printf "%s|%s|%s\n" "${0##*/}" "$GTK_THEME" "$*" >> "$FIXTURE_LOG"\n'
                'printf "%s" "$$" > "$FIXTURE_ROOT/${0##*/}.pid"\n'
                "exec sleep 30",
            )
        self.isolated(
            "control start-tray-applets\n"
            "for name in nm-applet warp-taskbar; do\n"
            '    wait_for "$FIXTURE_ROOT/$name.pid"\n'
            '    pid=$(cat "$FIXTURE_ROOT/$name.pid")\n'
            '    until [[ $(cat "/proc/$pid/comm") == sleep ]]; do sleep 0.01; done\n'
            "done\n"
            "for _ in {1..6}; do control start-tray-applets & done\n"
            "wait\n"
            "for name in nm-applet warp-taskbar; do\n"
            '    pid=$(cat "$FIXTURE_ROOT/$name.pid")\n'
            '    kill "$pid"\n'
            '    until [[ ! -e "/proc/$pid" ]]; do sleep 0.01; done\n'
            '    rm "$FIXTURE_ROOT/$name.pid"\n'
            "done\n"
            "control start-tray-applets\n"
            'wait_for "$FIXTURE_ROOT/nm-applet.pid"\n'
            'wait_for "$FIXTURE_ROOT/warp-taskbar.pid"'
        )
        self.assertCountEqual(
            self.log.read_text().splitlines(),
            ["nm-applet|Adwaita:dark|--indicator", "warp-taskbar|Adwaita:dark|"] * 2,
        )

    def test_tray_launcher_does_not_restart_existing_warp_client(self):
        self.optional_groups(["warp"])
        self.mock(
            "warp-taskbar",
            'printf started >> "$FIXTURE_LOG"\nwhile :; do sleep 0.05; done',
        )
        self.isolated(
            'warp-taskbar &\nwait_for "$FIXTURE_LOG"\ncontrol start-tray-applets'
        )
        self.assertEqual(self.log.read_text(), "started")

    def test_reload_desktop_restarts_only_its_own_components(self):
        self.waybar_fixture()
        self.optional_groups(["bluetooth"])
        layers = self.root / "layers"
        layers.mkdir()
        loop = "while :; do sleep 0.05; done"

        def component(name, layer=None):
            body = (
                f'printf "{name} %s\\n" "$$" >> "$FIXTURE_LOG"\n'
                f'[[ ! -e "$FIXTURE_ROOT/crash-{name}" ]] || exit 1\n'
            )
            if layer:
                remove = f'rm -f "$FIXTURE_ROOT/layers/{layer}"'
                body += (
                    f'[[ -e "$FIXTURE_ROOT/hidden-{layer}" ]] || '
                    f'touch "$FIXTURE_ROOT/layers/{layer}"\n'
                    f"trap '{remove}; exit 0' TERM\n"
                    f"trap '{remove}; touch \"$FIXTURE_ROOT/{name}.usr1\"; exit 0' USR1\n"
                )
            return body + f'printf "%s" "$$" > "$FIXTURE_ROOT/{name}.pid"\n{loop}'

        self.mock("waybar", component("waybar", "waybar"))
        for applet in ("nm-applet", "blueman-applet", "warp-taskbar"):
            self.mock(applet, component(applet))
        self.mock("hypridle", "exit 1")
        self.mock(
            "systemctl",
            'printf "systemctl %s\\n" "$*" >> "$FIXTURE_LOG"\n'
            'case "$2" in\n'
            '  is-active) [[ -e "$FIXTURE_ROOT/active-$4" ]] ;;\n'
            '  restart) [[ ! -e "$FIXTURE_ROOT/fail-$3" ]] ;;\n'
            "esac",
        )
        self.mock(
            "mako",
            'printf "mako\\n" >> "$FIXTURE_LOG"\n'
            'printf "%s" "$$" > "$FIXTURE_ROOT/mako.pid"\n'
            "/usr/bin/python3 -c 'from gi.repository import Gio, GLib\n"
            'Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.Notifications", 0)\n'
            "GLib.MainLoop().run()'",
        )
        self.mock("makoctl", 'printf "makoctl %s\\n" "$*" >> "$FIXTURE_LOG"')
        self.mock(
            "dbus-update-activation-environment",
            'printf "env %s\\n" "$*" >> "$FIXTURE_LOG"',
        )
        polkit = Path("/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1")
        if polkit.exists():
            self.mock("polkit-agent", 'printf "polkit\\n" >> "$FIXTURE_LOG"')
            end = self.launch.index("--")
            self.launch[end:end] = [
                "--ro-bind",
                str(self.bin / "polkit-agent"),
                str(polkit),
            ]
        for unit in ("hypridle.service", "hype-sleep-watch.service"):
            (self.root / f"active-{unit}").touch()
        scripts = self.home / ".config/scripts"
        scripts.mkdir(parents=True)
        shutil.copy(shutil.which("bash"), scripts / "hype-notch")
        notch = self.root / "notch-env"
        notch.write_text(
            "[[ $0 == */hype-notch ]] || return 0\n"
            '[[ $WAYLAND_DISPLAY != other ]] || { printf "%s" "$$" > "$FIXTURE_ROOT/other.pid"; '
            f"{loop}; }}\n" + component("notch", "hype-notch")
        )
        session = SESSION | {"BASH_ENV": str(notch)}
        self.isolated(
            "control start-waybar &\n"
            '"$HOME/.config/scripts/hype-notch" < /dev/null &\n'
            'WAYLAND_DISPLAY=other "$HOME/.config/scripts/hype-notch" < /dev/null &\n'
            "control start-tray-applets\n"
            "warp-taskbar &\n"
            "mako &\n"
            "for name in waybar notch other nm-applet blueman-applet warp-taskbar mako; do\n"
            '    wait_for "$FIXTURE_ROOT/$name.pid"\n'
            "done\n"
            'other=$(cat "$FIXTURE_ROOT/other.pid")\n'
            'warp=$(cat "$FIXTURE_ROOT/warp-taskbar.pid")\n'
            "control reload-desktop\n"
            'kill -0 "$other" "$warp"',
            extra_env=session,
            timeout=20,
        )
        started = [line.split()[0] for line in self.log.read_text().splitlines()]
        for name, count in [
            ("waybar", 2),
            ("notch", 2),
            ("nm-applet", 2),
            ("blueman-applet", 2),
            ("warp-taskbar", 1),
            ("mako", 1),
            ("polkit", int(polkit.exists())),
        ]:
            self.assertEqual(started.count(name), count, name)
        self.assertTrue((self.root / "notch.usr1").exists())
        log = self.log.read_text()
        for call in (
            "makoctl reload",
            "env --systemd WAYLAND_DISPLAY",
            "systemctl --user restart hypridle.service",
            "systemctl --user restart hype-sleep-watch.service",
            "systemctl --user start hype-clipboard-watch.service",
        ):
            self.assertIn(call, log)
        self.assertNotIn("restart hype-clipboard-watch.service", log)
        requests = map(json.loads, self.take_lines(self.root / "niri-log"))
        self.assertIn({"Action": {"LoadConfigFile": {}}}, list(requests))

        for path in layers.iterdir():
            path.unlink()
        for flag in ("fail-hypridle.service", "crash-nm-applet", "hidden-waybar"):
            (self.root / flag).touch()
        self.log.unlink()
        began = time.monotonic()
        failed = self.isolated(
            'rm "$FIXTURE_ROOT/waybar.pid"\n'
            "if control reload-desktop; then exit 3; fi\n"
            'kill -0 "$(cat "$FIXTURE_ROOT/waybar.pid")"',
            extra_env=session,
            timeout=20,
        )
        self.assertLess(time.monotonic() - began, 14)
        summary = failed.stderr.rpartition("Could not restart: ")[2].split("\n")[0]
        self.assertEqual(sorted(summary.split(", ")), ["Bar", "Idle", "Tray"])
        started = [line.split()[0] for line in self.log.read_text().splitlines()]
        self.assertEqual(started.count("nm-applet"), 1)
        self.assertEqual(started.count("mako"), 1)

        self.log.unlink()
        with (self.runtime / "hype-reload.lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.control("reload-desktop", extra_env=SESSION)
        self.assertFalse(self.log.exists())

    def test_bar_commands_leave_other_session_bars_alone(self):
        self.waybar_fixture()
        (self.root / "layers").mkdir()
        self.mock(
            "waybar",
            "if [[ $WAYLAND_DISPLAY == other ]]; then\n"
            '    printf "%s" "$$" > "$FIXTURE_ROOT/other.pid"\n'
            "else\n"
            "    trap 'rm -f \"$FIXTURE_ROOT/layers/waybar\"; exit 0' TERM\n"
            '    touch "$FIXTURE_ROOT/layers/waybar"\n'
            '    printf "%s" "$$" > "$FIXTURE_ROOT/mine.pid"\n'
            "fi\n"
            "while :; do sleep 0.05; done",
        )
        self.isolated(
            "control start-waybar &\n"
            "WAYLAND_DISPLAY=other waybar &\n"
            'wait_for "$FIXTURE_ROOT/mine.pid"\n'
            'wait_for "$FIXTURE_ROOT/other.pid"\n'
            'other=$(cat "$FIXTURE_ROOT/other.pid")\n'
            'rm "$FIXTURE_ROOT/mine.pid"\n'
            "control reload-desktop bar\n"
            'kill -0 "$other"\n'
            'wait_for "$FIXTURE_ROOT/mine.pid"\n'
            'mine=$(cat "$FIXTURE_ROOT/mine.pid")\n'
            "control stop-waybar\n"
            'while kill -0 "$mine" 2>/dev/null; do sleep 0.01; done\n'
            'kill -0 "$other"',
            extra_env=SESSION,
            timeout=20,
        )

    def test_reload_desktop_refuses_outside_the_niri_session(self):
        self.mock("waybar", 'touch "$FIXTURE_LOG"')
        for env in ({}, SESSION | {"NIRI_SOCKET": ""}):
            result = self.control("reload-desktop", extra_env=env, status=1)
            self.assertIn("needs WAYLAND_DISPLAY and NIRI_SOCKET", result.stderr)
        self.assertFalse(self.log.exists())
        self.assertEqual(self.niri_actions(), [])

    def reload_wallpaper_while_its_lock_is_held(self, daemon, script):
        self.mock(
            "awww-daemon", 'printf "%s" "$$" > "$FIXTURE_ROOT/awww.pid"\n' + daemon
        )
        current = self.home / ".local/state/niri/current_wallpaper"
        current.parent.mkdir(parents=True)
        current.touch()
        with (self.runtime / "hype-wallpaper.lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            return self.isolated(
                'awww-daemon &\nwait_for "$FIXTURE_ROOT/awww.pid"\n' + script,
                extra_env=SESSION,
            )

    def test_reload_replaces_a_wedged_daemon_within_the_deadline(self):
        failed = self.reload_wallpaper_while_its_lock_is_held(
            "/usr/bin/python3 -c 'import os, socket, time\n"
            "server = socket.socket(socket.AF_UNIX)\n"
            'server.bind(os.environ["XDG_RUNTIME_DIR"] + "/" + os.environ["WAYLAND_DISPLAY"] + "-awww-daemon.sock")\n'
            "server.listen()\n"
            "time.sleep(60)'",
            'wait_for "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY-awww-daemon.sock"\n'
            "began=$EPOCHREALTIME\n"
            "if control reload-desktop wallpaper; then exit 3; fi\n"
            '! kill -0 "$(cat "$FIXTURE_ROOT/awww.pid")"\n'
            'printf "%s" "$(( ${EPOCHREALTIME/./} - ${began/./} ))"',
        )
        self.assertIn("Wallpaper did not become ready", failed.stderr)
        self.assertLess(int(failed.stdout), 5_000_000)

    def test_reload_keeps_a_daemon_that_answers_ping_while_its_lock_is_held(self):
        self.reload_wallpaper_while_its_lock_is_held(
            "/usr/bin/python3 -c 'import os, socket, struct\n"
            "server = socket.socket(socket.AF_UNIX)\n"
            'server.bind(os.environ["XDG_RUNTIME_DIR"] + "/" + os.environ["WAYLAND_DISPLAY"] + "-awww-daemon.sock")\n'
            "server.listen()\n"
            "while True:\n"
            "    conn = server.accept()[0]\n"
            '    code = struct.unpack("=QQ", conn.recv(16, socket.MSG_WAITALL))[0]\n'
            '    conn.sendall(struct.pack("=QQ", 6 if code == 0 else 5, 0))\n'
            "    conn.close()'",
            'wait_for "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY-awww-daemon.sock"\n'
            "control reload-desktop wallpaper\n"
            'kill -0 "$(cat "$FIXTURE_ROOT/awww.pid")"',
        )

    def test_menu_toggle_closes_existing_menu_and_reopens_after_cancel(self):
        self.mock("wofi", "while :; do sleep 0.05; done")
        self.mock(
            "delayed-picker",
            'printf "%s\n" "$*" >> "$FIXTURE_LOG"\nsleep 0.2\nexec wofi "$@"',
        )
        self.isolated(
            "for count in 1 2; do\n"
            '    control menu-toggle delayed-picker --dmenu "two words" & first=$!\n'
            '    until [[ -e "$FIXTURE_LOG" ]] && (( $(wc -l < "$FIXTURE_LOG") >= count )); do sleep 0.01; done\n'
            '    control menu-toggle delayed-picker --dmenu "two words"\n'
            "    status=0\n"
            '    wait "$first" || status=$?\n'
            "    [[ $status == 143 ]]\n"
            "done"
        )
        self.assertEqual(self.log.read_text().splitlines(), ["--dmenu two words"] * 2)

    def test_menu_toggle_closes_and_reopens_a_custom_picker(self):
        self.mock(
            "custom-picker",
            'printf "open\n" >> "$FIXTURE_LOG"\nwhile :; do sleep 0.05; done',
        )
        self.isolated(
            "for count in 1 2; do\n"
            "    control menu-toggle custom-picker & first=$!\n"
            '    until [[ -e "$FIXTURE_LOG" ]] && (( $(wc -l < "$FIXTURE_LOG") >= count )); do sleep 0.01; done\n'
            "    control menu-toggle custom-picker\n"
            '    status=0; wait "$first" || status=$?\n'
            "    [[ $status == 143 ]]\n"
            "done"
        )
        self.assertEqual(self.log.read_text().splitlines(), ["open", "open"])

    def test_menu_toggle_preserves_arguments_input_output_and_exit_status(self):
        result = self.control("menu-toggle", "printf", "%s", "two words")
        self.assertEqual(result.stdout, "two words")
        result = self.control("menu-toggle", "cat", input_text="stdin kept\n")
        self.assertEqual(result.stdout, "stdin kept\n")
        self.control("menu-toggle", "sh", "-c", "exit 7", status=7)

    def desktop_entry(self, name, fields):
        applications = self.home / ".local/share/applications"
        applications.mkdir(parents=True, exist_ok=True)
        (applications / name).write_text("[Desktop Entry]\nType=Application\n" + fields)

    def test_native_launcher_searches_visible_desktop_entries_and_launches_literal_args(
        self,
    ):
        self.mock("fixture-app", 'printf "%s\\n" "$@" > "$FIXTURE_LOG"')
        self.desktop_entry(
            "fixture.desktop",
            'Name=Fixture Launch\nExec=fixture-app "two words" "literal & value"\n',
        )
        self.desktop_entry(
            "hidden.desktop",
            "Name=Fixture Hidden\nExec=fixture-app hidden\nNoDisplay=true\n",
        )
        self.gui_control(
            "app-launcher", text="fixture hidden", keys=["Return", "Escape"]
        )
        self.assertFalse(self.log.exists())
        self.gui_control("app-launcher", text="fixture launch", keys=["Return"])
        self.assertEqual(
            self.log.read_text().splitlines(), ["two words", "literal & value"]
        )

    def test_launch_default_color_picker_preserves_copy_argument(self):
        self.mock("hyprpicker", 'printf "%s\\n" "$@" > "$FIXTURE_LOG"')
        self.isolated('control launch-default color-picker\nwait_for "$FIXTURE_LOG"')
        self.assertEqual(self.log.read_text().splitlines(), ["-a"])

    def test_launch_default_uses_configured_browser(self):
        self.mock("fixture-app", 'printf "%s\\n" "$@" > "$FIXTURE_LOG"')
        self.desktop_entry(
            "fixture-browser.desktop",
            "Name=Fixture Browser\nExec=fixture-app browser\nMimeType=x-scheme-handler/https;\n",
        )
        (self.home / ".config/mimeapps.list").write_text(
            "[Default Applications]\nx-scheme-handler/https=fixture-browser.desktop;\n"
        )
        self.isolated('control launch-default browser\nwait_for "$FIXTURE_LOG"')
        self.assertEqual(self.log.read_text().splitlines(), ["browser"])

    def test_copilot_single_press_prefers_vs_code_to_default_editor(self):
        self.mock("fixture-app", 'printf "%s\\n" "$@" > "$FIXTURE_LOG"')
        self.desktop_entry(
            "com.microsoft.VSCode.desktop",
            "Name=Visual Studio Code\nExec=fixture-app vscode\n",
        )
        self.desktop_entry(
            "fixture-editor.desktop",
            "Name=Default editor\nExec=fixture-app editor\nMimeType=text/plain;\n",
        )
        (self.home / ".config/mimeapps.list").write_text(
            "[Default Applications]\ntext/plain=fixture-editor.desktop;\n"
        )
        self.isolated('control copilot-shortcut\nwait_for "$FIXTURE_LOG"')
        self.assertEqual(self.log.read_text().splitlines(), ["vscode"])
        self.log.unlink()
        (self.root / "locked").touch()
        self.control("copilot-shortcut")
        self.assertFalse(self.log.exists())

    def test_stealth_indicator_preserves_markup_and_hides_inactive_service(self):
        (self.root / "stealth").mkdir()
        (self.root / "stealth/active").touch()
        self.set_unit("tor.service", "inactive")
        self.assertEqual(self.control("stealth-indicator").stdout, "\n\n")
        self.set_unit("tor.service", "active")
        active = self.control("stealth-indicator").stdout
        self.assertEqual(
            active.splitlines(),
            [
                str(self.home / ".config/waybar/icons/stealth.svg"),
                "Stealth mode active · Tor routing",
            ],
        )
        status = self.isolated(
            '"${HYPE_CONTROL_FIXTURE%/*}/hype-status" stealth-indicator'
        )
        self.assertEqual(status.stdout, active)

    def test_stealth_indicator_detects_legacy_active_installation(self):
        (self.root / "stealth").mkdir()
        self.set_unit("tor.service", "active")
        self.mock("stealth", '[[ "$*" == version ]]\nprintf "stealth-transparent-v1\n"')
        self.assertIn("Tor routing", self.control("stealth-indicator").stdout)
        self.mock("stealth", 'printf "stealth-transparent-v2\n"')
        self.assertEqual(self.control("stealth-indicator").stdout, "\n\n")

    def niri_actions(self):
        return [
            json.loads(line)["Action"]
            for line in self.take_lines(self.root / "niri-log")
        ]

    def bus_actions(self):
        return [json.loads(line) for line in self.take_lines(self.root / "login-log")]


if __name__ == "__main__":
    unittest.main(verbosity=2)
