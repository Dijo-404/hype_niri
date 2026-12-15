#!/usr/bin/env python3
"""Run native GTK/clipboard/keyboard checks on a private headless compositor.

Requires test-only Sway, Cargo and wtype. No connection to the desktop's bus,
clipboard, input devices or application state is passed to child processes.
"""

import contextlib
import os
import shutil
import signal
import subprocess
import tempfile
import time
from pathlib import Path

from fixture import BINARY, REPO, headless_sway, start_bus, stop, tool

NOTCH = BINARY.with_name("hype-notch")
CARGO_CASES = [
    ("hype-desktop", "dialog::tests::gtk4_search_password_qr_and_remote_toggle"),
    (
        "hype-desktop",
        "dialog::tests::gtk4_wallpaper_preview_loads_inside_the_control_event_loop",
    ),
    ("hype-notch", "ui::tests::gtk4_parity_and_native_dbus"),
    (
        "hype-desktop",
        "splash::tests::gtk4_reload_splash_covers_every_output_and_exits_after_input_closes",
    ),
    (
        "hype-desktop",
        "keyboard::protocol_tests::gtk_entry_receives_complete_unicode_sequence",
    ),
    (
        "hype-desktop",
        "clipboard::protocol_tests::native_watch_copy_image_sensitive_singleton_and_shutdown",
    ),
]


def cargo_case(cargo, package, case):
    def run(env, _root):
        result = subprocess.run(
            [
                cargo,
                "test",
                "--locked",
                "-p",
                package,
                case,
                "--",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ],
            cwd=REPO,
            env=env,
            capture_output=True,
            text=True,
            timeout=300,
            check=False,
        )
        if result.returncode:
            raise RuntimeError(f"{case}\n{result.stdout}\n{result.stderr}")

    return run


def holds(pid, path):
    with contextlib.suppress(FileNotFoundError):
        return any(
            os.readlink(fd) == str(path) for fd in Path(f"/proc/{pid}/fd").iterdir()
        )
    return False


def notch_shelf_survives_a_reload_but_not_a_quit(env, root):
    if not NOTCH.is_file():
        raise RuntimeError(f"Build hype-notch first: {NOTCH}")
    item = Path(env["XDG_CACHE_HOME"]) / "hype-niri/notch-shelf/item-fixture"
    item.mkdir(parents=True)
    (item / "kept.txt").write_text("kept")
    # Without curl on PATH the notch cannot request weather from wttr.in.
    env = env | {"PATH": str(root / "empty"), "HOME": str(root / "home")}
    for sent, kept in ((signal.SIGUSR1, True), (signal.SIGTERM, False)):
        with (root / "notch.log").open("a") as log:
            notch = subprocess.Popen([str(NOTCH)], env=env, stdout=log, stderr=log)
        try:
            for _ in range(200):
                if holds(notch.pid, item) or notch.poll() is not None:
                    break
                time.sleep(0.05)
            if not holds(notch.pid, item):
                raise RuntimeError(
                    "The notch did not restore its shelf item\n"
                    + (root / "notch.log").read_text()
                )
            notch.send_signal(sent)
            status = notch.wait(timeout=10)
        finally:
            stop(notch)
        if status or item.exists() != kept:
            raise RuntimeError(
                f"After {sent.name} the notch exited with {status} and the shelf "
                + ("item should be kept" if kept else "item should be removed")
            )


def main():
    sway = tool("sway")
    wtype = shutil.which("wtype")
    grim = tool("grim")
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
    if not sway or not wtype or not Path(cargo).is_file():
        raise SystemExit(
            "Install test-only Sway, wtype and Cargo to run isolated GUI checks"
        )
    cases = [(case, cargo_case(cargo, package, case)) for package, case in CARGO_CASES]
    cases.append(
        (
            "notch::shelf_survives_a_reload_but_not_a_quit",
            notch_shelf_survives_a_reload_but_not_a_quit,
        )
    )
    cases = [
        (name, run)
        for name, run in cases
        if os.environ.get("HYPE_GUI_CASE", "") in name
    ]
    if not cases:
        raise RuntimeError("No GUI test matches HYPE_GUI_CASE")
    with (
        tempfile.TemporaryDirectory(prefix="hype-native-protocol-") as temporary,
        contextlib.ExitStack() as cleanup,
    ):
        root = Path(temporary)
        runtime = root / "runtime"
        runtime.mkdir(mode=0o700)
        home = root / "home"
        home.mkdir()
        env = {
            key: value
            for key, value in os.environ.items()
            if key not in ("WAYLAND_SOCKET", "NIRI_SOCKET", "DISPLAY")
        }
        # Keep HOME only for Cargo's existing toolchain; all desktop XDG roots are private.
        env.update(
            XDG_RUNTIME_DIR=str(runtime),
            XDG_CONFIG_HOME=str(home / ".config"),
            XDG_DATA_HOME=str(home / ".local/share"),
            XDG_STATE_HOME=str(home / ".local/state"),
            XDG_CACHE_HOME=str(home / ".cache"),
            PULSE_SERVER=f"unix:{root / 'absent-pulse'}",
            HYPE_NATIVE_PROTOCOL_TESTS="1",
            HYPE_CONTROL_TEST_BINARY=str(BINARY),
        )
        if grim and not shutil.which("grim"):
            env["PATH"] += os.pathsep + str(Path(grim).parent)
        address = start_bus(root, cleanup.callback)
        env.update(DBUS_SESSION_BUS_ADDRESS=address, DBUS_SYSTEM_BUS_ADDRESS=address)
        env = headless_sway(
            root,
            env,
            "output HEADLESS-1 resolution 2880x1800 scale 2 position 0 0\n"
            "output HEADLESS-2 resolution 1920x1080 scale 1 position 1440 0\n"
            "output * bg #3a5f8f solid_color\n"
            "input * xkb_layout us\n",
            2,
            cleanup.callback,
        )
        # Establish an input seat without sending text or accessing real devices.
        cleanup.callback(stop, subprocess.Popen([wtype, "-s", "300000"], env=env))
        for name, run in cases:
            if name.startswith("splash::") and not grim:
                print(f"SKIP {name} (grim missing)", flush=True)
                continue
            run(env, root)
            print(f"PASS {name}", flush=True)


if __name__ == "__main__":
    main()
