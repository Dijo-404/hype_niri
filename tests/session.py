#!/usr/bin/env python3
"""Check native monitor and sleep commands against isolated desktop services."""

import concurrent.futures
import fcntl
import json
import select
import shutil
import socket
import unittest

from fixture import RuntimeFixture


class MonitorTests(RuntimeFixture):
    def test_monitor_power_actions_use_native_ipc(self):
        for state, action in [("on", "PowerOnMonitors"), ("off", "PowerOffMonitors")]:
            with self.subTest(state=state):
                self.control("monitors", state)
                requests = [
                    json.loads(line) for line in self.take_lines(self.root / "niri-log")
                ]
                self.assertEqual(requests, [{"Action": {action: {}}}])

    def test_invalid_monitor_actions_do_not_change_outputs(self):
        for arguments in [(), ("toggle",), ("on", "extra")]:
            self.control("monitors", *arguments, status=1)
            self.assertFalse((self.root / "niri-log").exists())

    def test_sleep_lock_starts_locker_when_logind_has_no_session(self):
        (self.root / "no-session").touch()
        self.mock(
            "hyprlock",
            'touch "$FIXTURE_ROOT/locker-started"\nwhile :; do sleep 0.05; done',
        )
        self.isolated(
            'control prepare-sleep && exit 1\nwait_for "$FIXTURE_ROOT/locker-started"'
        )

    def test_sleep_lock_rejects_a_non_wayland_session_and_still_locks(self):
        (self.root / "tty-session").touch()
        self.mock(
            "hyprlock",
            'touch "$FIXTURE_ROOT/locker-started"\nwhile :; do sleep 0.05; done',
        )
        self.isolated(
            'control prepare-sleep && exit 1\nwait_for "$FIXTURE_ROOT/locker-started"'
        )

    def test_sleep_watcher_preserves_caffeine_and_blanks_before_releasing_delay(self):
        scripts = self.home / ".config/scripts"
        scripts.mkdir(parents=True)
        hook = scripts / "prepare-sleep.sh"
        hook.symlink_to("hype-control")
        readiness = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
        self.addCleanup(readiness.close)
        notify_socket = self.root / "notify-service"
        readiness.bind(str(notify_socket))
        readiness.settimeout(3)
        self.mock(
            "hyprlock",
            'touch "$FIXTURE_ROOT/locker-started"\n'
            'until [[ -e "$FIXTURE_ROOT/locked" ]]; do sleep 0.01; done\n'
            "while :; do sleep 0.05; done",
        )

        def inhibitor(kind):
            what, reader = self.bus.inhibitors.get(timeout=3)
            self.addCleanup(reader.close)
            self.assertEqual(what, kind)
            reader.settimeout(3)
            return reader

        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
            running = executor.submit(
                self.isolated,
                'state="$XDG_RUNTIME_DIR/caffeine_state"\n'
                "control caffeine toggle\n"
                'initial=$(cat "$state")\n'
                '"${HYPE_CONTROL_FIXTURE%/*}/hype-status" prepare-sleep --watch & watcher=$!\n'
                'until [[ ! -L "$HOME/.config/scripts/prepare-sleep.sh" ]]; do sleep 0.01; done\n'
                'wait_for "$FIXTURE_ROOT/locker-started"\n'
                '[[ ! -e "$FIXTURE_ROOT/niri-log" ]]\n'
                'touch "$FIXTURE_ROOT/locked"\n'
                'wait_for "$FIXTURE_ROOT/resumed"\n'
                '[[ $(cat "$state") == "$initial" ]]\n'
                "control caffeine status\n"
                'kill "$watcher"\n'
                'wait "$watcher" || :',
                extra_env={"NOTIFY_SOCKET": str(notify_socket)},
            )
            idle = inhibitor("idle")
            delay = inhibitor("sleep")
            self.assertEqual(readiness.recv(32), b"READY=1")
            self.bus.prepare_for_sleep(True)
            self.assertEqual(delay.recv(1), b"")
            self.assertTrue((self.root / "locked").exists())
            self.assertEqual(select.select([idle], [], [], 0)[0], [])
            self.assertEqual(
                self.niri_requests.get_nowait(), {"Action": {"PowerOffMonitors": {}}}
            )

            self.bus.prepare_for_sleep(False)
            inhibitor("sleep")
            # Let the watcher finish resume before terminating its PID namespace.
            self.assertEqual(
                self.niri_requests.get(timeout=3), {"Action": {"PowerOnMonitors": {}}}
            )
            (self.root / "resumed").touch()
            result = running.result(timeout=5)

        self.assertEqual(
            [json.loads(line)["class"] for line in result.stdout.splitlines()],
            ["activated", "activated"],
        )

    def test_sleep_watcher_locks_while_resume_waits_for_the_display_lock(self):
        self.mock(
            "hyprlock",
            'touch "$FIXTURE_ROOT/locker-started" "$FIXTURE_ROOT/locked"\n'
            "while :; do sleep 0.05; done",
        )
        with (self.runtime / "hype-copilot-displays.lock").open("w") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
                running = executor.submit(
                    self.isolated,
                    '"${HYPE_CONTROL_FIXTURE%/*}/hype-status" prepare-sleep --watch & watcher=$!\n'
                    'until [[ -e "$FIXTURE_ROOT/slept" ]]; do sleep 0.01; done\n'
                    'kill "$watcher"\n'
                    'wait "$watcher" || :',
                )
                what, delay = self.bus.inhibitors.get(timeout=3)
                self.addCleanup(delay.close)
                self.assertEqual(what, "sleep")
                delay.settimeout(3)
                self.bus.prepare_for_sleep(False)
                self.bus.prepare_for_sleep(True)
                self.assertEqual(delay.recv(1), b"")
                self.assertTrue((self.root / "locker-started").exists())
                self.assertEqual(
                    self.niri_requests.get(timeout=3),
                    {"Action": {"PowerOffMonitors": {}}},
                )
                (self.root / "slept").touch()
                running.result(timeout=5)


class CaffeineTests(RuntimeFixture):
    def test_holder_stays_tracked_from_other_binaries_and_orphans_recover(self):
        other = self.root / "other"
        other.mkdir()
        shutil.copy2(self.binary.with_name("hype-status"), other)

        def inhibitor():
            what, reader = self.bus.inhibitors.get(timeout=5)
            self.addCleanup(reader.close)
            self.assertEqual(what, "idle")
            reader.settimeout(5)
            return reader

        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
            running = executor.submit(
                self.isolated,
                'other() { "$FIXTURE_ROOT/other/hype-status" caffeine "$@"; }\n'
                "control caffeine toggle\n"
                "other\n"
                '[[ -e "$XDG_RUNTIME_DIR/caffeine_pid" ]]\n'
                'rm "$XDG_RUNTIME_DIR/caffeine_pid" "$XDG_RUNTIME_DIR/caffeine_state"\n'
                "other\n"
                "started=${EPOCHREALTIME//[!0-9]/}\n"
                "control caffeine toggle\n"
                "(( ${EPOCHREALTIME//[!0-9]/} - started < 1000000 ))\n"
                "control caffeine toggle\n"
                "other stop\n"
                "other",
            )
            orphan = inhibitor()
            self.assertEqual(orphan.recv(1), b"")
            self.assertEqual(inhibitor().recv(1), b"")
            result = running.result(timeout=15)

        self.assertEqual(
            [json.loads(line)["class"] for line in result.stdout.splitlines()],
            [
                "activated",
                "activated",
                "activated",
                "deactivated",
                "activated",
                "deactivated",
            ],
        )


class DoctorTests(RuntimeFixture):
    def test_doctor_reports_desktop_processes_without_niri_service(self):
        self.mock("waybar", 'touch "$FIXTURE_LOG"\nwhile :; do sleep 0.05; done')
        result = self.isolated(
            "waybar & bar=$!\n"
            'wait_for "$FIXTURE_LOG"\n'
            "control doctor\n"
            'kill "$bar"\n'
            'wait "$bar" || :'
        )
        rows = [line.split() for line in result.stdout.splitlines()]
        self.assertIn("waybar", [row[1] for row in rows if len(row) > 1])
        self.assertNotIn("hype-control", [row[1] for row in rows if len(row) > 1])
        self.assertIn("skipped the stray process check", result.stdout)


if __name__ == "__main__":
    unittest.main()
