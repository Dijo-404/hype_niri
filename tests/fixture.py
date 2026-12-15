"""Isolate native desktop launcher tests from the user's processes and services."""

import concurrent.futures
import json
import os
import queue
import shutil
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path

try:
    from gi.repository import Gio, GLib
except ImportError:
    Gio = GLib = None

REPO = Path(__file__).resolve().parents[1]
BINARY = Path(
    os.environ.get(
        "HYPE_CONTROL_BINARY",
        Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target"))
        / "debug/hype-control",
    )
).resolve()
PREFIX = Path.home() / ".cache/hype-niri/notch-build-deps/usr"
SYSTEMD = "org.freedesktop.systemd1"
LOGIN = "org.freedesktop.login1"
SYSTEMD_PATH = "/org/freedesktop/systemd1"
LOGIN_PATH = "/org/freedesktop/login1"
SESSION_PATH = LOGIN_PATH + "/session/test"
UNIT_NAMES = {
    "warp-svc.service": SYSTEMD_PATH + "/unit/warp_2dsvc_2eservice",
    "tor.service": SYSTEMD_PATH + "/unit/tor_2eservice",
    "stealth.service": SYSTEMD_PATH + "/unit/stealth_2eservice",
}


class NiriFixture(socketserver.StreamRequestHandler):
    def handle(self):
        request = self.rfile.readline(65536)
        with self.server.log.open("ab") as log:
            log.write(request)
        self.server.requests.put(json.loads(request))
        layers = self.server.log.with_name("layers")
        reply = "Handled"
        if layers.is_dir() and request in (b'"Outputs"\n', b'"Layers"\n'):
            output = "TEST-1"
            reply = {
                "Outputs": {"Outputs": {output: {"name": output, "logical": {}}}},
                "Layers": {
                    "Layers": [
                        {"namespace": path.name, "output": output}
                        for path in layers.iterdir()
                    ]
                },
            }[json.loads(request)]
        self.wfile.write(json.dumps({"Ok": reply}).encode() + b"\n")


def windows(node):
    yield node
    for child in node.get("nodes", []) + node.get("floating_nodes", []):
        yield from windows(child)


def tool(name):
    found = shutil.which(name) or PREFIX / "bin" / name
    return str(found) if Path(found).is_file() else None


def stop(process):
    if process.poll() is None:
        process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def start_bus(root, add_cleanup):
    """Serve a bus with no activatable services, so tests never start host programs."""
    config = root / "bus.conf"
    config.write_text(
        f"<busconfig><type>session</type><listen>unix:path={root / 'bus'}</listen>"
        "<auth>EXTERNAL</auth><auth>ANONYMOUS</auth><allow_anonymous/>"
        '<policy context="default"><allow send_destination="*"/>'
        '<allow receive_sender="*"/><allow own="*"/></policy></busconfig>'
    )
    daemon = subprocess.Popen(
        [
            "dbus-daemon",
            "--nofork",
            "--nopidfile",
            "--print-address=1",
            f"--config-file={config}",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )

    def stop_daemon():
        daemon.terminate()
        daemon.communicate(timeout=3)

    add_cleanup(stop_daemon)
    address = daemon.stdout.readline().strip()
    if not address:
        raise RuntimeError(daemon.stderr.read())
    return address


def sandbox(root, *mounts):
    return [
        shutil.which("bwrap"),
        "--die-with-parent",
        "--unshare-pid",
        "--unshare-net",
        "--ro-bind",
        "/",
        "/",
        "--bind",
        str(root),
        str(root),
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/run",
        *mounts,
        "--",
    ]


def headless_sway(root, env, config, outputs, add_cleanup):
    runtime = Path(env["XDG_RUNTIME_DIR"])
    (root / "sway.conf").write_text(config)
    env = {
        key: value
        for key, value in env.items()
        if key not in ("SWAYSOCK", "WAYLAND_DISPLAY")
    } | {
        "WLR_BACKENDS": "headless",
        "WLR_HEADLESS_OUTPUTS": str(outputs),
        "WLR_RENDERER": "pixman",
        "GDK_BACKEND": "wayland",
        "GSK_RENDERER": "cairo",
        "GTK_A11Y": "none",
    }
    libraries = os.pathsep.join(
        filter(
            None,
            (
                str(PREFIX / "lib") if (PREFIX / "lib").is_dir() else None,
                env.get("LD_LIBRARY_PATH"),
            ),
        )
    )
    log = (root / "sway.log").open("w")
    add_cleanup(log.close)
    compositor = subprocess.Popen(
        [tool("sway"), "--unsupported-gpu", "-c", str(root / "sway.conf")],
        env=env | {"LD_LIBRARY_PATH": libraries},
        stdout=log,
        stderr=log,
    )
    add_cleanup(stop, compositor)
    for _ in range(100):
        sockets = list(runtime.glob("sway-ipc.*.sock"))
        displays = [path for path in runtime.glob("wayland-*") if path.is_socket()]
        if sockets and displays:
            return env | {
                "SWAYSOCK": str(sockets[0]),
                "WAYLAND_DISPLAY": displays[0].name,
            }
        if compositor.poll() is not None:
            break
        time.sleep(0.05)
    raise RuntimeError(
        "Private compositor did not start\n" + (root / "sway.log").read_text()
    )


def interface_info(name, body):
    return Gio.DBusNodeInfo.new_for_xml(
        f'<node><interface name="{name}">{body}</interface></node>'
    ).interfaces[0]


class BusFixture:
    """Serve D-Bus objects from a private GLib thread and fail the test on handler errors."""

    def __init__(self, root, add_cleanup):
        self.root = root
        self.errors = []
        self.connections = []
        self.address = start_bus(root, add_cleanup)
        self.ready = threading.Event()
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()
        add_cleanup(self.close)
        if not self.ready.wait(5):
            raise RuntimeError("Private D-Bus fixture did not start")
        if self.errors:
            raise self.errors.pop()

    def run(self):
        self.context = GLib.MainContext.new()
        self.context.push_thread_default()
        try:
            self.serve()
            self.loop = GLib.MainLoop.new(self.context, False)
            self.ready.set()
            self.loop.run()
            for connection in self.connections:
                connection.close_sync()
        except Exception as error:  # noqa: BLE001 - relay fixture thread failures to unittest.
            self.errors.append(error)
            self.ready.set()
        finally:
            self.context.pop_thread_default()

    def connect(self):
        connection = Gio.DBusConnection.new_for_address_sync(
            self.address,
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        self.connections.append(connection)
        return connection

    def name(self, method, name, connection=None):
        reply = (connection or self.connections[0]).call_sync(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            method,
            GLib.Variant("(su)", (name, 0))
            if method == "RequestName"
            else GLib.Variant("(s)", (name,)),
            None,
            Gio.DBusCallFlags.NONE,
            3000,
            None,
        )
        if method == "RequestName":
            assert reply.unpack() == (1,), reply
        return reply

    def export(self, path, info, connection=None):
        (connection or self.connections[0]).register_object(
            path,
            info,
            self.guard(self.method),
            self.guard(self.get_property),
            self.guard(self.set_property),
        )

    def guard(self, handler):
        def guarded(*args):
            try:
                return handler(*args)
            except Exception as error:
                self.errors.append(error)
                if not isinstance(args[-1], Gio.DBusMethodInvocation):
                    raise
                args[-1].return_dbus_error("org.example.Fixture.Error", str(error))
                return None

        return guarded

    def method(self, *args):
        raise AssertionError(f"Unexpected D-Bus call {args[3]}.{args[4]}")

    def get_property(self, *args):
        raise AssertionError(f"Unexpected D-Bus property read {args[3]}.{args[4]}")

    def set_property(self, *args):
        raise AssertionError(f"Unexpected D-Bus property write {args[3]}.{args[4]}")

    def invoke(self, callback):
        done = threading.Event()
        result = []
        errors = []

        def call(_data):
            try:
                result.append(callback())
            except Exception as error:  # noqa: BLE001 - relay fixture callback failures to unittest.
                errors.append(error)
            finally:
                done.set()
            return GLib.SOURCE_REMOVE

        self.context.invoke_full(GLib.PRIORITY_DEFAULT, call, None)
        if not done.wait(5):
            raise RuntimeError("Private D-Bus fixture stopped responding")
        if errors:
            raise errors[0]
        return result[0]

    def close(self):
        if hasattr(self, "loop"):
            self.loop.quit()
        self.thread.join(timeout=3)
        if self.errors:
            raise self.errors[0]


class PrivateBus(BusFixture):
    def __init__(self, root, add_cleanup):
        self.inhibitors = queue.Queue()
        self.jobs = 0
        super().__init__(root, add_cleanup)

    def serve(self):
        self.connect()
        self.export(
            SYSTEMD_PATH,
            interface_info(
                SYSTEMD + ".Manager",
                """
                <method name="GetUnit">
                    <arg type="s" direction="in"/>
                    <arg type="o" direction="out"/>
                </method>
                <method name="LoadUnit">
                    <arg type="s" direction="in"/>
                    <arg type="o" direction="out"/>
                </method>
                <method name="StartUnit">
                    <arg type="s" direction="in"/>
                    <arg type="s" direction="in"/>
                    <arg type="o" direction="out"/>
                </method>
                <method name="StopUnit">
                    <arg type="s" direction="in"/>
                    <arg type="s" direction="in"/>
                    <arg type="o" direction="out"/>
                </method>
                <method name="ResetFailedUnit"><arg type="s" direction="in"/></method>
                <method name="Subscribe"/>
                <signal name="JobRemoved">
                    <arg type="u"/><arg type="o"/><arg type="s"/><arg type="s"/>
                </signal>
                """,
            ),
        )
        for path in UNIT_NAMES.values():
            self.export(
                path,
                interface_info(
                    SYSTEMD + ".Unit",
                    '<property name="ActiveState" type="s" access="read"/>',
                ),
            )
        self.export(
            LOGIN_PATH,
            interface_info(
                LOGIN + ".Manager",
                """
                <method name="GetSession">
                    <arg type="s" direction="in"/>
                    <arg type="o" direction="out"/>
                </method>
                <method name="Inhibit">
                    <arg type="s" direction="in"/>
                    <arg type="s" direction="in"/>
                    <arg type="s" direction="in"/>
                    <arg type="s" direction="in"/>
                    <arg type="h" direction="out"/>
                </method>
                <signal name="PrepareForSleep"><arg type="b"/></signal>
                <method name="Suspend"><arg type="b" direction="in"/></method>
                <method name="Reboot"><arg type="b" direction="in"/></method>
                <method name="PowerOff"><arg type="b" direction="in"/></method>
                """,
            ),
        )
        self.export(
            SESSION_PATH,
            interface_info(
                LOGIN + ".Session",
                '<property name="LockedHint" type="b" access="read"/>'
                '<property name="Type" type="s" access="read"/>',
            ),
        )
        for name in (SYSTEMD, LOGIN):
            self.name("RequestName", name)

    def method(self, _conn, _sender, _path, interface, method, args, invocation):
        if method == "Subscribe":
            invocation.return_value(None)
        elif interface == SYSTEMD + ".Manager":
            name = args.unpack()[0]
            unit = self.root / name
            if name not in UNIT_NAMES or not unit.exists():
                invocation.return_dbus_error(
                    SYSTEMD + ".NoSuchUnit", f"{name} is not loaded"
                )
            elif method in ("GetUnit", "LoadUnit"):
                invocation.return_value(GLib.Variant("(o)", (UNIT_NAMES[name],)))
            else:
                with (self.root / "systemd-log").open("a") as log:
                    log.write(json.dumps([method, name]) + "\n")
                if method == "ResetFailedUnit":
                    if unit.read_text() == "failed":
                        unit.write_text("inactive")
                    invocation.return_value(None)
                    return
                result = self.root / f"{name}.{method}"
                unit.write_text(
                    result.read_text()
                    if result.exists()
                    else "active"
                    if method == "StartUnit"
                    else "inactive"
                )
                self.jobs += 1
                job = f"{SYSTEMD_PATH}/job/{self.jobs}"
                invocation.return_value(GLib.Variant("(o)", (job,)))
                self.connections[0].emit_signal(
                    None,
                    SYSTEMD_PATH,
                    SYSTEMD + ".Manager",
                    "JobRemoved",
                    GLib.Variant("(uoss)", (self.jobs, job, name, "done")),
                )
        elif method == "GetSession":
            assert args.unpack() == ("test-session",), args
            if (self.root / "no-session").exists():
                invocation.return_dbus_error(
                    LOGIN + ".NoSuchSession", "No session for this caller"
                )
                return
            invocation.return_value(GLib.Variant("(o)", (SESSION_PATH,)))
        elif method == "Inhibit":
            what, _, _, mode = args.unpack()
            assert (what, mode) in (("idle", "block"), ("sleep", "delay")), args
            reader, writer = socket.socketpair()
            with writer:
                fds = Gio.UnixFDList.new()
                handle = fds.append(writer.fileno())
                invocation.return_value_with_unix_fd_list(
                    GLib.Variant("(h)", (handle,)), fds
                )
            self.inhibitors.put((what, reader))
        else:
            assert method in ("Suspend", "Reboot", "PowerOff"), method
            if method == "Suspend":
                assert (self.root / "locked").exists()
            else:
                assert not (self.root / "runtime/caffeine_state").exists()
            with (self.root / "login-log").open("a") as log:
                log.write(json.dumps([method, args.unpack()]) + "\n")
            invocation.return_value(None)

    def get_property(self, _conn, _sender, path, interface, name):
        if (interface, name) == (LOGIN + ".Session", "LockedHint"):
            return GLib.Variant("b", (self.root / "locked").exists())
        if (interface, name) == (LOGIN + ".Session", "Type"):
            tty = (self.root / "tty-session").exists()
            return GLib.Variant("s", "tty" if tty else "wayland")
        assert (interface, name) == (SYSTEMD + ".Unit", "ActiveState")
        unit = next(unit for unit, key in UNIT_NAMES.items() if key == path)
        return GLib.Variant("s", (self.root / unit).read_text())

    def prepare_for_sleep(self, sleeping):
        self.connections[0].emit_signal(
            None,
            LOGIN_PATH,
            LOGIN + ".Manager",
            "PrepareForSleep",
            GLib.Variant("(b)", (sleeping,)),
        )

    def close(self):
        try:
            super().close()
        finally:
            while not self.inhibitors.empty():
                _, reader = self.inhibitors.get_nowait()
                reader.close()


@unittest.skipUnless(
    Gio and shutil.which("bwrap") and shutil.which("dbus-daemon"),
    "Install python-gobject, bubblewrap and dbus-daemon",
)
class RuntimeFixture(unittest.TestCase):
    repo = REPO
    binary = BINARY

    def setUp(self):
        self.assertTrue(
            self.binary.is_file(), f"Build hype-control first: {self.binary}"
        )
        temporary = tempfile.TemporaryDirectory(prefix="hype-launcher-test-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.runtime = self.root / "runtime"
        self.runtime.mkdir(mode=0o700)
        self.home = self.root / "home"
        self.home.mkdir()
        (self.home / ".config").mkdir()
        self.bin = self.root / "bin"
        self.bin.mkdir()
        for utility in ("cat", "cp", "printf", "rm", "sh", "sleep", "touch", "wc"):
            (self.bin / utility).symlink_to(shutil.which(utility))
        self.log = self.root / "application-log"
        self.bus = PrivateBus(self.root, self.addCleanup)
        niri_socket = self.root / "niri"
        niri = socketserver.UnixStreamServer(str(niri_socket), NiriFixture)
        niri.log = self.root / "niri-log"
        self.niri_requests = niri.requests = queue.Queue()
        self.addCleanup(niri.server_close)
        niri_thread = threading.Thread(target=niri.serve_forever, daemon=True)
        niri_thread.start()
        self.addCleanup(niri_thread.join, 3)
        self.addCleanup(niri.shutdown)

        self.environment = os.environ | {
            "HOME": str(self.home),
            "PATH": str(self.bin),
            "XDG_CONFIG_HOME": str(self.home / ".config"),
            "XDG_STATE_HOME": str(self.home / ".local/state"),
            "XDG_CACHE_HOME": str(self.home / ".cache"),
            "XDG_RUNTIME_DIR": str(self.runtime),
            "XDG_DATA_HOME": str(self.home / ".local/share"),
            "XDG_DATA_DIRS": str(self.root / "empty-data"),
            "XDG_SESSION_ID": "test-session",
            "DBUS_SYSTEM_BUS_ADDRESS": self.bus.address,
            "DBUS_SESSION_BUS_ADDRESS": self.bus.address,
            "NIRI_SOCKET": str(niri_socket),
            "DISPLAY": "",
            "WAYLAND_DISPLAY": "",
            "FIXTURE_ROOT": str(self.root),
            "TMPDIR": str(self.root),
            "FIXTURE_LOG": str(self.log),
            "HYPE_CONTROL_FIXTURE": str(self.binary),
        }
        self.environment.pop("GTK_THEME", None)
        self.environment.pop("WAYBAR_CONFIG", None)
        self.environment.pop("WAYLAND_SOCKET", None)
        self.launch = sandbox(
            self.root,
            "--ro-bind-try",
            str(self.root / "stealth"),
            "/run/stealth",
            "--ro-bind",
            str(self.bin),
            "/usr/local/bin",
        ) + ["/usr/bin/bash", "-euc"]

    def native_gui(self):
        """Use a private headless compositor; never connect test input to the desktop."""
        if hasattr(self, "gui_environment"):
            return self.gui_environment
        self.gui_swaymsg = tool("swaymsg")
        self.gui_wtype = shutil.which("wtype")
        if not tool("sway") or not self.gui_swaymsg or not self.gui_wtype:
            self.skipTest(
                "Native GTK tests require headless Sway, swaymsg and test-only wtype"
            )
        self.gui_environment = headless_sway(
            self.root,
            self.environment,
            "output HEADLESS-1 resolution 1280x800\ninput * xkb_layout us\n",
            1,
            self.addCleanup,
        )
        return self.gui_environment

    def gui_control(
        self, *args, keys=(), text=None, title=None, status=0, toggle=False
    ):
        gui_env = self.native_gui()
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
            running = executor.submit(
                self.control, *args, extra_env=gui_env, status=status
            )
            for _ in range(150):
                if running.done():
                    result = running.result()
                    self.fail(
                        "Native dialog exited before becoming visible: " + result.stderr
                    )
                tree = subprocess.check_output(
                    [self.gui_swaymsg, "-t", "get_tree"],
                    env=gui_env,
                    text=True,
                )
                visible = [
                    node
                    for node in windows(json.loads(tree))
                    if (node.get("app_id") or "").startswith("dev.hype_niri.Control")
                ]
                if visible:
                    if title:
                        self.assertEqual(visible[0]["name"], title)
                    break
                time.sleep(0.02)
            else:
                self.fail("Native dialog did not become visible")
            if toggle:
                self.control(*args, extra_env=gui_env)
                return running.result(timeout=10)
            # The virtual keyboard must exist before GTK receives focus on a headless seat.
            command = [self.gui_wtype, "-s", "100", "-d", "5"]
            if text is not None:
                command += [text]
            for key in keys:
                command += ["-k", key]
            subprocess.run(command, env=gui_env, check=True, timeout=3)
            return running.result(timeout=10)

    def mock(self, name, body):
        path = self.bin / name
        path.write_text("#!/usr/bin/bash\nset -eu\n" + body + "\n")
        path.chmod(0o755)

    def set_unit(self, name, state, **results):
        (self.root / name).write_text(state)
        for method, result in results.items():
            (self.root / f"{name}.{method}").write_text(result)

    def isolated(
        self, script, *args, extra_env=None, input_text=None, status=0, timeout=12
    ):
        setup = """
control() { "$HYPE_CONTROL_FIXTURE" "$@"; }
wait_for() {
    for ((attempt=0; attempt<300; attempt++)); do
        [[ ! -e "$1" ]] || return 0
        sleep 0.01
    done
    printf 'Fixture did not become ready: %s\n' "$1" >&2
    return 1
}
"""
        result = subprocess.run(
            self.launch + [setup + script, "fixture", *args],
            env=self.environment | (extra_env or {}),
            input=input_text,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
        self.assertEqual(result.returncode, status, result.stdout + result.stderr)
        return result

    def control(self, *args, **kwargs):
        return self.isolated('control "$@"', *args, **kwargs)

    @staticmethod
    def take_lines(path):
        if not path.exists():
            return []
        lines = path.read_text().splitlines()
        path.unlink()
        return lines
