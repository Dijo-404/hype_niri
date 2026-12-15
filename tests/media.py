#!/usr/bin/env python3
"""Run native media control against a private MPRIS bus, without playerctl."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from fixture import BINARY, BusFixture, GLib, interface_info

PLAYER = "org.mpris.MediaPlayer2.Player"
PATH = "/org/mpris/MediaPlayer2"


class Players(BusFixture):
    def __init__(self, root, players, add_cleanup):
        self.players = players
        self.owners = {}
        self.events = []
        super().__init__(root, add_cleanup)

    def serve(self):
        info = interface_info(
            PLAYER,
            '<method name="PlayPause"/><method name="Next"/><method name="Previous"/>'
            '<property name="PlaybackStatus" type="s" access="read"/>'
            + "".join(
                f'<property name="{key}" type="b" access="read"/>'
                for key in [
                    "CanControl",
                    "CanPlay",
                    "CanPause",
                    "CanGoNext",
                    "CanGoPrevious",
                ]
            ),
        )
        for player in self.players:
            connection = self.connect()
            self.owners[connection.get_unique_name()] = player
            self.export(PATH, info, connection)
            self.name("RequestName", player[0], connection)

    def method(self, connection, _sender, _path, interface, action, args, invocation):
        name = self.owners[connection.get_unique_name()][0]
        if name.endswith(".gone"):
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.NameHasNoOwner", "player quit"
            )
            return
        self.events.append([name, interface, action, args.unpack()])
        invocation.return_value(None)

    def get_property(self, connection, _sender, _path, _interface, key):
        _, status, capable = self.owners[connection.get_unique_name()]
        if key == "PlaybackStatus":
            return GLib.Variant("s", status)
        return GLib.Variant("b", capable)


class MediaTests(unittest.TestCase):
    def fixture(self, players):
        temporary = tempfile.TemporaryDirectory(prefix="hype-media-test-")
        self.addCleanup(temporary.cleanup)
        return Players(Path(temporary.name), players, self.addCleanup)

    def run_media(self, service, *args):
        return subprocess.run(
            [str(BINARY), "media", *args],
            env=os.environ
            | {"DBUS_SESSION_BUS_ADDRESS": service.address, "PATH": "/nonexistent"},
            text=True,
            capture_output=True,
            check=False,
            timeout=8,
        )

    def test_no_player_is_a_successful_noop_without_cli(self):
        service = self.fixture([])
        result = self.run_media(service, "play-pause")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(service.events, [])

    def test_playing_player_wins_and_all_media_actions_use_mpris(self):
        service = self.fixture(
            [
                ("org.mpris.MediaPlayer2.alpha", "Paused", True),
                ("org.mpris.MediaPlayer2.zeta", "Playing", True),
            ]
        )
        for action, method in [
            ("play-pause", "PlayPause"),
            ("next", "Next"),
            ("previous", "Previous"),
        ]:
            result = self.run_media(service, action)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                service.events[-1], ["org.mpris.MediaPlayer2.zeta", PLAYER, method, ()]
            )

    def test_player_disappearance_falls_back_to_another_capable_player(self):
        service = self.fixture(
            [
                ("org.mpris.MediaPlayer2.gone", "Playing", True),
                ("org.mpris.MediaPlayer2.remaining", "Paused", True),
            ]
        )
        result = self.run_media(service, "play-pause")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            service.events,
            [["org.mpris.MediaPlayer2.remaining", PLAYER, "PlayPause", ()]],
        )

    def test_incapable_player_is_skipped_and_invalid_action_does_not_control_players(
        self,
    ):
        service = self.fixture(
            [
                ("org.mpris.MediaPlayer2.alpha", "Playing", False),
                ("org.mpris.MediaPlayer2.beta", "Paused", True),
            ]
        )
        result = self.run_media(service, "next")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            service.events, [["org.mpris.MediaPlayer2.beta", PLAYER, "Next", ()]]
        )
        for args in [(), ("stop",), ("next", "extra")]:
            result = self.run_media(service, *args)
            self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(service.events), 1)


if __name__ == "__main__":
    unittest.main()
