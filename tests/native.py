#!/usr/bin/env python3
"""Exercise hype-control against private typed D-Bus services and temporary sysfs.

Run with /usr/bin/python3 after cargo build --workspace. No desktop control
commands are mocked: bubblewrap gives each real client a private PID namespace,
network namespace, /proc, /run and /sys so Waybar signals cannot escape tests.
"""

import ctypes.util
import json
import os
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from fixture import (
    BINARY,
    BusFixture,
    Gio,
    GLib,
    RuntimeFixture,
    interface_info,
    sandbox,
    windows,
)

STATUS = BINARY.with_name("hype-status")
NM = "org.freedesktop.NetworkManager"
NM_ROOT = "/org/freedesktop/NetworkManager"
SETTINGS = NM_ROOT + "/Settings"
DEVICE = NM_ROOT + "/Devices/1"
CONNECTION = NM + ".Settings.Connection"
UP = "org.freedesktop.UPower"
UP_ROOT = "/org/freedesktop/UPower"
BATTERY = UP_ROOT + "/devices/DisplayDevice"
PP = UP + ".PowerProfiles"
PP_ROOT = UP_ROOT + "/PowerProfiles"
PROPERTIES = "org.freedesktop.DBus.Properties"


def interface(name, methods=(), properties=()):
    body = ""
    for method, inputs, outputs in methods:
        body += f'<method name="{method}">'
        body += "".join(f'<arg type="{t}" direction="in"/>' for t in inputs)
        body += "".join(f'<arg type="{t}" direction="out"/>' for t in outputs)
        body += "</method>"
    body += "".join(
        f'<property name="{n}" type="{t}" access="{a}"/>' for n, t, a in properties
    )
    return interface_info(name, body)


def settings_variant(value):
    """Keep NM's nested variant types intact, especially u32 channel and ay SSID."""
    result = {}
    for index in range(value.n_children()):
        section = value.get_child_value(index)
        name = section.get_child_value(0).get_string()
        result[name] = {}
        properties = section.get_child_value(1)
        for index in range(properties.n_children()):
            entry = properties.get_child_value(index)
            key = entry.get_child_value(0).get_string()
            result[name][key] = entry.get_child_value(1).get_variant()
    return result


class DesktopBus(BusFixture):
    def serve(self):
        self.connection = self.connect()
        self.profiles = {}
        self.active_connections = {}
        self.events = []
        self.fail_five = False
        self.deactivation_delay_ms = 0
        self.expected_device = DEVICE
        self.power_sets = []
        self.evaluations = 0
        self.profile_reads = 0
        self.notifications = []
        self.brightness = []
        self.props = {
            (NM_ROOT, NM): {"ActiveConnections": GLib.Variant("ao", [])},
            (DEVICE, NM + ".Device"): {
                "DeviceType": GLib.Variant("u", 2),
                "Interface": GLib.Variant("s", "wlan-fixture"),
            },
            (DEVICE, NM + ".Device.Wireless"): {
                "WirelessCapabilities": GLib.Variant("u", 0x440)
            },
            (UP_ROOT, UP): {"OnBattery": GLib.Variant("b", True)},
            (BATTERY, UP + ".Device"): {
                "IsPresent": GLib.Variant("b", True),
                "Type": GLib.Variant("u", 2),
                "Percentage": GLib.Variant("d", 70.0),
            },
            (PP_ROOT, PP): {
                "ActiveProfile": GLib.Variant("s", "performance"),
                "Profiles": GLib.Variant(
                    "aa{sv}",
                    [
                        {"Profile": GLib.Variant("s", p)}
                        for p in ["performance", "balanced", "power-saver"]
                    ],
                ),
            },
        }
        self.export(
            NM_ROOT,
            interface(
                NM,
                [
                    ("GetDevices", [], ["ao"]),
                    ("GetDeviceByIpIface", ["s"], ["o"]),
                    ("ActivateConnection", ["o", "o", "o"], ["o"]),
                    ("DeactivateConnection", ["o"], []),
                ],
                [("ActiveConnections", "ao", "read")],
            ),
        )
        self.export(
            SETTINGS,
            interface(
                NM + ".Settings",
                [
                    ("ListConnections", [], ["ao"]),
                    ("AddConnection", ["a{sa{sv}}"], ["o"]),
                ],
            ),
        )
        for path, iface in [
            (DEVICE, NM + ".Device"),
            (DEVICE, NM + ".Device.Wireless"),
            (UP_ROOT, UP),
            (BATTERY, UP + ".Device"),
            (PP_ROOT, PP),
        ]:
            self.export(
                path,
                interface(
                    iface,
                    properties=[
                        (
                            key,
                            value.get_type_string(),
                            "readwrite" if key == "ActiveProfile" else "read",
                        )
                        for key, value in self.props[path, iface].items()
                    ],
                ),
            )
        self.export(
            "/org/freedesktop/Notifications",
            interface(
                "org.freedesktop.Notifications",
                [("Notify", ["s", "u", "s", "s", "s", "as", "a{sv}", "i"], ["u"])],
            ),
        )
        for name in [NM, UP, PP, "org.freedesktop.Notifications"]:
            self.name("RequestName", name)

    def get_property(self, _connection, _sender, path, iface, key):
        if (iface, key) == (UP, "OnBattery"):
            self.evaluations += 1
        return self.props[path, iface][key]

    def set_property(self, _connection, _sender, path, iface, key, value):
        self.power_sets.append(value.unpack())
        self.change(path, iface, key, value)
        return True

    def change(self, path, iface, key, value):
        self.props[path, iface][key] = value
        self.connection.emit_signal(
            None,
            path,
            PROPERTIES,
            "PropertiesChanged",
            GLib.Variant("(sa{sv}as)", (iface, {key: value}, [])),
        )
        self.connection.flush_sync(None)

    def add_profile(self, valid=True, password="saved-fixture-password", band="a"):
        path = f"{SETTINGS}/{len(self.profiles) + 1}"
        self.profiles[path] = {
            "connection": {
                "id": GLib.Variant("s", "Hype Hotspot"),
                "uuid": GLib.Variant("s", f"fixture-{len(self.profiles)}"),
                "interface-name": GLib.Variant("s", "wlan-fixture"),
                "type": GLib.Variant("s", "802-11-wireless"),
            },
            "802-11-wireless": {
                "mode": GLib.Variant("s", "ap" if valid else "infrastructure"),
                "ssid": GLib.Variant("ay", b"Hype-Niri"),
                "band": GLib.Variant("s", band),
                "channel": GLib.Variant("u", 36 if band == "a" else 1),
            },
            "802-11-wireless-security": {"psk": GLib.Variant("s", password)},
            "ipv4": {"method": GLib.Variant("s", "shared")},
        }
        self.register_profile(path)
        return path

    def register_profile(self, path):
        self.export(
            path,
            interface(
                CONNECTION,
                [
                    ("GetSettings", [], ["a{sa{sv}}"]),
                    ("GetSecrets", ["s"], ["a{sa{sv}}"]),
                    ("Update", ["a{sa{sv}}"], []),
                    ("UpdateUnsaved", ["a{sa{sv}}"], []),
                ],
            ),
        )

    def method(self, _connection, _sender, path, iface, method, args, invocation):
        if method == "Notify":
            self.notifications.append(args.unpack())
            invocation.return_value(GLib.Variant("(u)", (1,)))
        elif method == "SetBrightness":
            self.brightness.append(args.unpack())
            invocation.return_value(None)
        elif method == "ListConnections":
            invocation.return_value(GLib.Variant("(ao)", (list(self.profiles),)))
        elif method == "GetDevices":
            devices = [p for p, interface in self.props if interface == NM + ".Device"]
            invocation.return_value(GLib.Variant("(ao)", (devices,)))
        elif method == "GetDeviceByIpIface":
            (name,) = args.unpack()
            device = next(
                path
                for (path, interface), props in self.props.items()
                if interface == NM + ".Device" and props["Interface"].unpack() == name
            )
            invocation.return_value(GLib.Variant("(o)", (device,)))
        elif method == "GetSettings":
            self.profile_reads += 1
            settings = {
                section: dict(values) for section, values in self.profiles[path].items()
            }
            settings.get("802-11-wireless-security", {}).pop("psk", None)
            invocation.return_value(GLib.Variant("(a{sa{sv}})", (settings,)))
        elif method == "GetSecrets":
            assert args.unpack() == ("802-11-wireless-security",), args
            invocation.return_value(
                GLib.Variant(
                    "(a{sa{sv}})",
                    (
                        {
                            "802-11-wireless": {},
                            "802-11-wireless-security": self.profiles[path].get(
                                "802-11-wireless-security", {}
                            ),
                        },
                    ),
                )
            )
        elif method == "AddConnection":
            new_path = f"{SETTINGS}/{len(self.profiles) + 1}"
            self.profiles[new_path] = settings_variant(args.get_child_value(0))
            self.profiles[new_path]["connection"]["uuid"] = GLib.Variant(
                "s", "created-fixture-uuid"
            )
            self.register_profile(new_path)
            self.events.append(("add", new_path))
            invocation.return_value(GLib.Variant("(o)", (new_path,)))
        elif method in ("Update", "UpdateUnsaved"):
            settings = settings_variant(args.get_child_value(0))
            # NM merges saved system secrets omitted by Update (GetSettings excludes them).
            secret = self.profiles[path].get("802-11-wireless-security", {}).get("psk")
            if secret is not None:
                settings.setdefault("802-11-wireless-security", {}).setdefault(
                    "psk", secret
                )
            self.profiles[path] = settings
            self.events.append(
                (method, path, settings["802-11-wireless"]["band"].unpack())
            )
            invocation.return_value(None)
        elif method == "ActivateConnection":
            profile, device, specific = args.unpack()
            assert device == self.expected_device and specific == "/", (
                "Activation selected another Wi-Fi adapter"
            )
            assert not any(
                self.props[p, NM + ".Connection.Active"]["State"].unpack() == 3
                for p in self.active_connections
            ), "Activation raced an unfinished deactivation"
            settings = self.profiles[profile]
            band = settings["802-11-wireless"]["band"].unpack()
            active = f"{NM_ROOT}/ActiveConnection/{len(self.events) + 1}"
            self.props[active, NM + ".Connection.Active"] = {
                "Connection": GLib.Variant("o", profile),
                "State": GLib.Variant("u", 4 if self.fail_five and band == "a" else 2),
            }
            self.export(
                active,
                interface(
                    NM + ".Connection.Active",
                    properties=[
                        ("Connection", "o", "read"),
                        ("State", "u", "read"),
                    ],
                ),
            )
            self.active_connections[active] = profile
            self.props[NM_ROOT, NM]["ActiveConnections"] = GLib.Variant(
                "ao", list(self.active_connections)
            )
            self.events.append(("activate", profile, band))
            invocation.return_value(GLib.Variant("(o)", (active,)))
        elif method == "DeactivateConnection":
            (active,) = args.unpack()
            self.events.append(("deactivate", active))
            self.props[active, NM + ".Connection.Active"]["State"] = GLib.Variant(
                "u", 3
            )

            def complete(_data=None):
                self.active_connections.pop(active)
                self.props[NM_ROOT, NM]["ActiveConnections"] = GLib.Variant(
                    "ao", list(self.active_connections)
                )
                self.props[active, NM + ".Connection.Active"]["State"] = GLib.Variant(
                    "u", 4
                )
                return GLib.SOURCE_REMOVE

            if self.deactivation_delay_ms:
                source = GLib.timeout_source_new(self.deactivation_delay_ms)
                source.set_callback(complete)
                source.attach(self.context)
            else:
                complete()
            invocation.return_value(None)
        else:
            raise AssertionError(f"Unexpected fixture method {iface}.{method}")

    def snapshot(self):
        return self.invoke(
            lambda: {
                "events": list(self.events),
                "sets": list(self.power_sets),
                "evaluations": self.evaluations,
                "notifications": list(self.notifications),
                "brightness": list(self.brightness),
                "profile_reads": self.profile_reads,
                "profiles": {
                    p: {
                        s: {k: v.unpack() for k, v in values.items()}
                        for s, values in sections.items()
                    }
                    for p, sections in self.profiles.items()
                },
            }
        )


@unittest.skipUnless(
    Gio and shutil.which("dbus-daemon") and shutil.which("bwrap"),
    "Install python-gobject, dbus-daemon and bubblewrap",
)
class NativeRuntimeTests(unittest.TestCase):
    def setUp(self):
        self.assertTrue(BINARY.is_file(), f"Build hype-control first: {BINARY}")
        temporary = tempfile.TemporaryDirectory(prefix="hype-native-runtime-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.runtime = self.root / "runtime"
        self.runtime.mkdir(mode=0o700)
        self.home = self.root / "home"
        self.home.mkdir()
        self.bus = DesktopBus(self.root, self.addCleanup)
        self.environment = os.environ | {
            "HOME": str(self.home),
            "XDG_RUNTIME_DIR": str(self.runtime),
            "XDG_CONFIG_HOME": str(self.home / ".config"),
            "XDG_STATE_HOME": str(self.home / ".local/state"),
            "DBUS_SYSTEM_BUS_ADDRESS": self.bus.address,
            "DBUS_SESSION_BUS_ADDRESS": self.bus.address,
            "HWMON_ROOT": str(self.root / "hwmon"),
            "THERMAL_ROOT": str(self.root / "thermal"),
            "DISPLAY": "",
            "WAYLAND_DISPLAY": "",
        }
        self.launch = sandbox(
            self.root,
            "--tmpfs",
            "/sys",
            "--bind-try",
            str(self.root / "backlight"),
            "/sys/class/backlight",
        )

    def run_control(self, *args, success=True, binary=BINARY):
        result = subprocess.run(
            self.launch + [str(binary), *args],
            env=self.environment,
            capture_output=True,
            text=True,
            timeout=8,
            check=False,
        )
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        return result

    def start_policy(self):
        process = subprocess.Popen(
            self.launch + [str(STATUS), "auto-power-profile"],
            env=self.environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        self.addCleanup(self.stop_policy, process)
        return process

    @staticmethod
    def stop_policy(process):
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
        try:
            process.communicate(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.communicate(timeout=3)

    def wait_for(self, predicate):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            snapshot = self.bus.snapshot()
            if predicate(snapshot):
                return snapshot
            time.sleep(0.02)
        self.fail(
            f"Native client did not reach expected D-Bus state: {self.bus.snapshot()}"
        )

    def change(self, path, iface, key, kind, value):
        def emit():
            started = self.bus.evaluations
            self.bus.change(path, iface, key, GLib.Variant(kind, value))
            return started

        before = self.bus.invoke(emit)
        self.wait_for(lambda state: state["evaluations"] > before)
        self.bus.invoke(emit)
        self.wait_for(lambda state: state["evaluations"] > before + 1)

    def test_hotspot_status_and_name_collisions_are_read_only(self):
        self.assertEqual(
            json.loads(self.run_control("hotspot", "status").stdout)["class"],
            "inactive",
        )
        self.bus.invoke(lambda: self.bus.add_profile(valid=False))
        result = self.run_control("hotspot", "start", success=False)
        self.assertIn("another connection", result.stderr)
        self.assertEqual(self.bus.snapshot()["events"], [])
        self.assertEqual(
            json.loads(self.run_control("hotspot", "status").stdout)["class"],
            "unavailable",
        )

        def duplicate():
            first = next(iter(self.bus.profiles.values()))
            first["802-11-wireless"]["mode"] = GLib.Variant("s", "ap")
            self.bus.add_profile()

        self.bus.invoke(duplicate)
        self.assertIn(
            "More than one", self.run_control("hotspot", "start", success=False).stderr
        )
        self.assertEqual(self.bus.snapshot()["events"], [])

    def test_hotspot_status_skips_a_vanished_active_connection(self):
        self.bus.invoke(self.bus.add_profile)
        self.bus.invoke(
            lambda: self.bus.props[NM_ROOT, NM].update(
                ActiveConnections=GLib.Variant("ao", [NM_ROOT + "/ActiveConnection/9"])
            )
        )
        self.assertEqual(
            json.loads(self.run_control("hotspot", "status").stdout)["class"],
            "inactive",
        )

    @unittest.skipUnless(STATUS.is_file(), "Build the hype-status binary")
    def test_hotspot_stream_updates_from_active_connections_without_profile_rescan(
        self,
    ):
        profile = self.bus.invoke(self.bus.add_profile)
        process = subprocess.Popen(
            self.launch + [str(STATUS), "hotspot"],
            env=self.environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        self.addCleanup(self.stop_policy, process)

        pending = bytearray()

        def read():
            while b"\n" not in pending:
                ready, _, _ = select.select([process.stdout], [], [], 2)
                self.assertTrue(ready, "Hotspot stream did not publish an update")
                chunk = os.read(process.stdout.fileno(), 65536)
                self.assertTrue(chunk, "Hotspot stream ended")
                pending.extend(chunk)
            end = pending.index(b"\n") + 1
            line = bytes(pending[:end])
            del pending[:end]
            return json.loads(line)["class"]

        self.assertEqual(read(), "inactive")
        before = self.bus.snapshot()["profile_reads"]
        active = NM_ROOT + "/ActiveConnection/1"

        def activate():
            self.bus.props[active, NM + ".Connection.Active"] = {
                "Connection": GLib.Variant("o", profile)
            }
            self.bus.export(
                active,
                interface(
                    NM + ".Connection.Active",
                    properties=[("Connection", "o", "read")],
                ),
            )
            self.bus.change(
                NM_ROOT, NM, "ActiveConnections", GLib.Variant("ao", [active])
            )

        self.bus.invoke(activate)
        self.assertEqual(read(), "active")
        self.bus.invoke(
            lambda: self.bus.change(
                NM_ROOT, NM, "ActiveConnections", GLib.Variant("ao", [])
            )
        )
        self.assertEqual(read(), "inactive")
        self.assertEqual(self.bus.snapshot()["profile_reads"], before)

    def test_hotspot_fallback_and_saved_password_survive_restart(self):
        profile = self.bus.invoke(self.bus.add_profile)
        self.bus.invoke(lambda: setattr(self.bus, "fail_five", True))
        self.bus.invoke(lambda: setattr(self.bus, "deactivation_delay_ms", 75))
        self.run_control("hotspot", "start")
        state = self.bus.snapshot()
        self.assertEqual(
            [event[2] for event in state["events"] if event[0] == "activate"],
            ["a", "bg"],
        )
        self.assertEqual(sum(event[0] == "deactivate" for event in state["events"]), 1)
        self.assertEqual(
            [event[0] for event in state["events"] if event[0].startswith("Update")],
            ["Update", "UpdateUnsaved"],
        )
        self.assertEqual(
            state["profiles"][profile]["802-11-wireless-security"]["psk"],
            "saved-fixture-password",
        )
        self.assertEqual(
            state["profiles"][profile]["802-11-wireless-security"]["proto"], ["rsn"]
        )
        self.assertEqual(
            json.loads(self.run_control("hotspot", "status").stdout)["class"], "active"
        )
        self.run_control("hotspot", "stop")
        self.run_control("hotspot", "start")
        state = self.bus.snapshot()
        self.assertFalse(any(event[0] == "add" for event in state["events"]))
        self.assertEqual(
            [event[2] for event in state["events"] if event[0] == "activate"],
            ["a", "bg", "bg"],
        )
        self.assertEqual(
            state["profiles"][profile]["802-11-wireless-security"]["psk"],
            "saved-fixture-password",
        )

    def test_hotspot_credentials_read_ssid_from_saved_settings(self):
        self.run_control("hotspot", "start")
        self.environment.pop("WAYLAND_SOCKET", None)
        result = self.run_control("hotspot", "credentials", success=False)
        self.assertIn("Cannot open desktop dialog", result.stderr)

    def test_hotspot_reuses_saved_adapter_instead_of_first_wifi_device(self):
        def second_adapter():
            self.bus.add_profile()
            self.bus.props[DEVICE, NM + ".Device"]["Interface"] = GLib.Variant(
                "s", "wlan-other"
            )
            device = NM_ROOT + "/Devices/2"
            self.bus.expected_device = device
            for iface, values in [
                (
                    NM + ".Device",
                    {
                        "DeviceType": GLib.Variant("u", 2),
                        "Interface": GLib.Variant("s", "wlan-fixture"),
                    },
                ),
                (
                    NM + ".Device.Wireless",
                    {"WirelessCapabilities": GLib.Variant("u", 0x40)},
                ),
            ]:
                self.bus.props[device, iface] = values
                self.bus.export(
                    device,
                    interface(
                        iface,
                        properties=[
                            (key, value.get_type_string(), "read")
                            for key, value in values.items()
                        ],
                    ),
                )

        self.bus.invoke(second_adapter)
        self.run_control("hotspot", "start")
        self.assertEqual(
            [
                event[2]
                for event in self.bus.snapshot()["events"]
                if event[0] == "activate"
            ],
            ["bg"],
        )

    def test_hotspot_creation_saves_one_secure_profile(self):
        self.run_control("hotspot", "start")
        self.run_control("hotspot", "start")
        state = self.bus.snapshot()
        self.assertEqual(sum(event[0] == "add" for event in state["events"]), 1)
        self.assertEqual(sum(event[0] == "activate" for event in state["events"]), 1)
        (profile,) = state["profiles"].values()
        self.assertEqual(profile["ipv4"]["method"], "shared")
        self.assertEqual(profile["ipv6"]["method"], "disabled")
        self.assertEqual(len(profile["802-11-wireless-security"]["psk"]), 24)
        self.assertEqual(profile["802-11-wireless-security"]["pairwise"], ["ccmp"])

    def test_cliphist_import_keeps_readable_entries_and_marks_the_database(self):
        database = self.root / "db"
        database.touch()
        cliphist = self.root / "bin/cliphist"
        cliphist.parent.mkdir()
        cliphist.write_text(
            rf"""#!/bin/sh
if [ "$1" = version ]; then printf 'db-path\t%s\n' '{database}' >&2; exit; fi
[ "$6" = '{database}' ] || exit 2
case "$7" in
list) printf '3\tc\n2\tb\n1\ta\n' ;;
decode) [ "$8" = 2 ] && exit 1; printf %s "$8" ;;
esac
"""
        )
        cliphist.chmod(0o755)
        self.environment["PATH"] = f"{cliphist.parent}:{os.environ['PATH']}"
        result = self.run_control("clipboard", "import-cliphist")
        self.assertIn("Imported 2 ", result.stdout)
        self.assertIn("cliphist entry 2 was not imported", result.stderr)
        state = self.home / ".local/state/hype-niri-clipboard"
        self.assertTrue((state / "cliphist-imported").is_file())
        listed = self.run_control("clipboard", "list").stdout.splitlines()
        self.assertEqual([line.split("\t")[1] for line in listed], ["3", "1"])

    def test_power_profile_cycle_wraps_and_skips_unavailable_modes(self):
        with ThreadPoolExecutor(max_workers=2) as executor:
            commands = [
                executor.submit(self.run_control, "power-profile", "cycle")
                for _ in range(2)
            ]
            for command in commands:
                command.result()
        self.run_control("power-profile", "cycle")
        self.assertEqual(
            self.bus.snapshot()["sets"], ["power-saver", "balanced", "performance"]
        )

        def supported_profiles(*names):
            self.bus.invoke(
                lambda: self.bus.change(
                    PP_ROOT,
                    PP,
                    "Profiles",
                    GLib.Variant(
                        "aa{sv}",
                        [{"Profile": GLib.Variant("s", name)} for name in names],
                    ),
                )
            )

        self.bus.invoke(
            lambda: self.bus.change(
                PP_ROOT, PP, "ActiveProfile", GLib.Variant("s", "balanced")
            )
        )
        supported_profiles("balanced", "power-saver")
        self.run_control("power-profile", "cycle")
        self.assertEqual(self.bus.snapshot()["sets"][-1], "power-saver")

        supported_profiles("power-saver")
        self.run_control("power-profile", "cycle")
        self.assertEqual(len(self.bus.snapshot()["sets"]), 4)

    @unittest.skipUnless(STATUS.is_file(), "Build the hype-status binary")
    def test_status_binary_runs_headless_controls_without_gtk(self):
        if shutil.which("readelf"):
            needed = subprocess.run(
                ["readelf", "-d", str(STATUS)],
                capture_output=True,
                text=True,
                check=True,
            ).stdout
            self.assertIn("libglib-2.0", needed)
            self.assertNotIn("libgtk-4", needed)
        status = self.run_control("power-profile", binary=STATUS).stdout
        self.assertEqual(json.loads(status)["class"], "performance")
        self.run_control("power-profile", "cycle", binary=STATUS)
        self.assertEqual(self.bus.snapshot()["sets"], ["power-saver"])
        menu = self.run_control("power-profile", "menu", success=False, binary=STATUS)
        self.assertIn("hype-control power-profile menu", menu.stderr)
        self.assertEqual(self.bus.snapshot()["sets"], ["power-saver"])

    def test_power_check_reports_boundaries_without_writing(self):
        for battery, percentage, policy in [
            (True, 29.999, "power-saver"),
            (True, 30.0, "balanced"),
            (False, 10.0, "performance"),
            (True, -1.0, ""),
            (True, float("nan"), ""),
        ]:
            with self.subTest(battery=battery, percentage=percentage):
                self.bus.invoke(
                    lambda battery=battery: self.bus.props[UP_ROOT, UP].update(
                        OnBattery=GLib.Variant("b", battery)
                    )
                )
                self.bus.invoke(
                    lambda percentage=percentage: self.bus.props[
                        BATTERY, UP + ".Device"
                    ].update(Percentage=GLib.Variant("d", percentage))
                )
                output = self.run_control("auto-power-profile", "--check").stdout
                fields = dict(line.split("=", 1) for line in output.splitlines())
                self.assertEqual(fields["policy"], policy)
                self.assertEqual(fields["target"], policy)
                self.assertEqual(
                    fields["available"], "power-saver balanced performance"
                )

        def limited_profiles():
            self.bus.props[UP_ROOT, UP]["OnBattery"] = GLib.Variant("b", False)
            self.bus.props[PP_ROOT, PP]["Profiles"] = GLib.Variant(
                "aa{sv}", [{"Profile": GLib.Variant("s", "balanced")}]
            )

        self.bus.invoke(limited_profiles)
        fields = dict(
            line.split("=", 1)
            for line in self.run_control(
                "auto-power-profile", "--check"
            ).stdout.splitlines()
        )
        self.assertEqual(
            (fields["policy"], fields["target"]), ("performance", "balanced")
        )
        self.assertEqual(self.bus.snapshot()["sets"], [])

    def test_power_events_preserve_manual_choice_until_transition_and_restart(self):
        process = self.start_policy()
        self.wait_for(lambda state: state["sets"] == ["balanced"])
        self.change(PP_ROOT, PP, "ActiveProfile", "s", "performance")
        self.change(BATTERY, UP + ".Device", "Percentage", "d", 50.0)
        self.assertEqual(self.bus.snapshot()["sets"], ["balanced"])
        self.change(BATTERY, UP + ".Device", "Percentage", "d", 29.0)
        self.wait_for(lambda state: state["sets"] == ["balanced", "power-saver"])
        self.change(UP_ROOT, UP, "OnBattery", "b", False)
        self.wait_for(
            lambda state: state["sets"] == ["balanced", "power-saver", "performance"]
        )

        def restart():
            self.bus.name("ReleaseName", PP)
            self.bus.props[PP_ROOT, PP]["ActiveProfile"] = GLib.Variant("s", "balanced")
            self.bus.name("RequestName", PP)

        self.bus.invoke(restart)
        self.wait_for(
            lambda state: (
                state["sets"]
                == ["balanced", "power-saver", "performance", "performance"]
            )
        )
        self.assertIsNone(process.poll())

    def test_temperature_selects_cpu_and_recovers_invalid_cached_sensor(self):
        self.assertEqual(
            json.loads(self.run_control("temperature").stdout)["class"], "missing"
        )

        def sensor(index, name, label, raw):
            directory = self.root / f"hwmon/hwmon{index}"
            directory.mkdir(parents=True)
            for key, value in [
                ("name", name),
                ("temp1_label", label),
                ("temp1_input", raw),
            ]:
                (directory / key).write_text(value + "\n")
            return directory / "temp1_input"

        sensor(0, "amdgpu", "edge", "100000")
        cpu = sensor(1, "coretemp", 'Package "CPU"', "74500")
        reading = json.loads(self.run_control("temperature").stdout)
        self.assertEqual((reading["text"], reading["class"]), ("75°", "warning"))
        self.assertIn('Package "CPU"', reading["tooltip"])
        sensor(2, "coretemp", "Core 0", "85000")
        cpu.write_text("invalid\n")
        reading = json.loads(self.run_control("temperature").stdout)
        self.assertEqual((reading["text"], reading["class"]), ("85°", "critical"))
        cache = self.runtime / "hype-niri-temp-sensor"
        self.assertEqual(
            Path(json.loads(cache.read_text())["path"]).name, "temp1_input"
        )

    def test_brightness_ramps_the_backlight_and_falls_back_to_logind(self):
        light = self.root / "backlight/intel_backlight"
        light.mkdir(parents=True)
        for key, value in [("max_brightness", "1000"), ("brightness", "500")]:
            (light / key).write_text(value + "\n")
        self.run_control("brightness", "up")
        self.assertEqual((light / "brightness").read_text(), "510")
        (*_, summary, _, _, hints, _) = self.bus.snapshot()["notifications"][-1]
        self.assertEqual(summary, "󰃟  Brightness: 51%")
        self.assertEqual((hints["value"], hints["category"]), (51, "brightness"))

        def logind():
            self.bus.export(
                "/org/freedesktop/login1/session/auto",
                interface(
                    "org.freedesktop.login1.Session",
                    [("SetBrightness", ["s", "s", "u"], [])],
                ),
            )
            self.bus.name("RequestName", "org.freedesktop.login1")

        self.bus.invoke(logind)
        (light / "brightness").chmod(0o444)
        self.run_control("brightness", "down")
        self.assertEqual(
            self.bus.snapshot()["brightness"],
            [
                ("backlight", "intel_backlight", value)
                for value in (509, 508, 507, 505, 504, 503, 502, 500)
            ],
        )
        self.assertEqual((light / "brightness").read_text(), "510")


class StealthManageTests(RuntimeFixture):
    def setUp(self):
        super().setUp()
        if not ctypes.util.find_library("nftables"):
            self.skipTest("Install nftables")
        if subprocess.run(
            [shutil.which("bwrap"), "--unshare-user", "--ro-bind", "/", "/", "true"],
            capture_output=True,
            check=False,
        ).returncode:
            self.skipTest("Stealth tests need unprivileged user namespaces")
        stealth = self.binary.with_name("stealth")
        self.assertTrue(stealth.is_file(), f"Build the workspace first: {stealth}")
        (self.bin / "stealth").symlink_to(stealth)
        self.mock("pkexec", 'exec "$@"')
        end = self.launch.index("--")
        self.launch[end:end] = [
            "--unshare-user",
            "--uid",
            "0",
            "--gid",
            "0",
            "--cap-add",
            "ALL",
            "--tmpfs",
            "/var/log",
        ]
        self.set_unit("tor.service", "inactive")

    def systemd_calls(self):
        return [json.loads(line) for line in self.take_lines(self.root / "systemd-log")]

    def test_start_resets_a_failed_service_and_reports_a_failed_start(self):
        self.set_unit("stealth.service", "failed", StartUnit="failed")
        result = self.control("stealth", "start", status=1)
        self.assertIn("Stealth service failed", result.stderr)
        self.assertIn("Stealth operation did not complete", result.stderr)
        self.assertEqual(
            self.systemd_calls(),
            [["ResetFailedUnit", "stealth.service"], ["StartUnit", "stealth.service"]],
        )

    def test_start_restarts_an_active_service_and_rejects_it_without_its_firewall(
        self,
    ):
        self.set_unit("stealth.service", "active")
        result = self.control("stealth", "start", status=1)
        self.assertIn("service is active without its stealth firewall", result.stdout)
        self.assertIn("Stealth health check failed", result.stderr)
        self.assertEqual(
            self.systemd_calls(),
            [["StopUnit", "stealth.service"], ["StartUnit", "stealth.service"]],
        )

    def test_stop_cancels_an_activating_start_and_clears_its_failure(self):
        self.set_unit("stealth.service", "activating", StopUnit="failed")
        result = self.control("stealth", "stop")
        self.assertIn("Stealth is already stopped.", result.stdout)
        self.assertIn("✓ Stealth disabled", result.stdout)
        self.assertEqual(
            self.systemd_calls(),
            [["StopUnit", "stealth.service"], ["ResetFailedUnit", "stealth.service"]],
        )
        self.assertEqual((self.root / "stealth.service").read_text(), "inactive")


BLUEMAN_CLIENT = """
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gio, Gtk

app = Gtk.Application(application_id="org.blueman.Manager")


responses = []


def respond(dialog, response, name):
    dialog.destroy()
    print(name, response, flush=True)
    responses.append(name)
    if len(responses) == 2:
        app.quit()


def notice(title, text, name):
    dialog = Gtk.MessageDialog(title=title, text=text)
    dialog.set_name("NotificationDialog")
    dialog.connect("response", respond, name)
    dialog.show()


def notify(*_):
    print("quit", flush=True)
    notice("Bluetooth", "Confirm passkey 123456", "passkey")
    notice("Blueman", "Device connected", "notice")


def activate(app):
    action = Gio.SimpleAction.new("Quit", None)
    action.connect("activate", notify)
    app.add_action(action)
    Gtk.ApplicationWindow(application=app, title="Bluetooth Devices").show()


app.connect("activate", activate)
raise SystemExit(app.run([]))
"""


class BluemanModuleTests(RuntimeFixture):
    def test_escape_quits_manager_and_only_plain_notifications_close_themselves(self):
        module = self.binary.with_name("libhype_blueman_keys.so")
        self.assertTrue(module.is_file(), f"Build the workspace first: {module}")
        env = self.native_gui() | {
            "GTK3_MODULES": str(module),
            "GSETTINGS_BACKEND": "memory",
            "NO_AT_BRIDGE": "1",
        }
        with subprocess.Popen(
            [sys.executable, "-c", BLUEMAN_CLIENT],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        ) as client:
            try:
                for _ in range(150):
                    if client.poll() is not None:
                        self.fail(client.stderr.read())
                    tree = subprocess.check_output(
                        [self.gui_swaymsg, "-t", "get_tree"], env=env
                    )
                    if any(
                        node.get("focused") and node.get("name") == "Bluetooth Devices"
                        for node in windows(json.loads(tree))
                    ):
                        break
                    time.sleep(0.02)
                else:
                    self.fail("Blueman Manager fixture did not get focus")
                subprocess.run(
                    [self.gui_wtype, "-s", "100", "-k", "Escape"],
                    env=env,
                    check=True,
                    timeout=3,
                )
                for _ in range(500):
                    if client.poll() is not None:
                        self.fail(client.stderr.read())
                    names = {
                        node.get("name")
                        for node in windows(
                            json.loads(
                                subprocess.check_output(
                                    [self.gui_swaymsg, "-t", "get_tree"], env=env
                                )
                            )
                        )
                    }
                    if "Blueman" not in names and "Bluetooth" in names:
                        break
                    time.sleep(0.02)
                else:
                    self.fail(f"Only the plain notification should close: {names}")
                subprocess.run(
                    [self.gui_swaymsg, '[title="^Bluetooth$"]', "focus"],
                    env=env,
                    check=True,
                    capture_output=True,
                )
                subprocess.run(
                    [self.gui_wtype, "-s", "100", "-k", "Escape"],
                    env=env,
                    check=True,
                    timeout=3,
                )
                stdout, stderr = client.communicate(timeout=10)
            finally:
                client.kill()
        self.assertEqual(
            stdout.split(), ["quit", "notice", "-4", "passkey", "-4"], stderr
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
