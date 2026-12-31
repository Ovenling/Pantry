#!/usr/bin/env python3
"""Regressions for the private compositor fixture's isolation and cleanup."""
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

from compositor_session import Session, isolated_environment


def alive(pid):
    try:
        # A reparented zombie no longer executes and cannot be reaped here.
        return Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[0] != 'Z'
    except FileNotFoundError:
        return False


class Isolation(unittest.TestCase):
    def test_inherited_desktop_endpoints_are_removed(self):
        inherited = {
            key: '/tmp/real-desktop' for key in (
                'DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK',
                'NIRI_SOCKET', 'HYPRLAND_INSTANCE_SIGNATURE', 'XAUTHORITY',
                'DBUS_SESSION_BUS_ADDRESS', 'DBUS_SYSTEM_BUS_ADDRESS',
                'AT_SPI_BUS_ADDRESS', 'XDG_ACTIVATION_TOKEN', 'NOTIFY_SOCKET',
                'QT_QPA_PLATFORM_PLUGIN_PATH', 'GDK_BACKEND', 'WLR_DRM_DEVICES',
                'MANGO_INSTANCE_SIGNATURE', 'WAYFIRE_SOCKET', '_WAYFIRE_SOCKET',
                'LABWC_CONFIG_DIR',
            )
        }
        inherited.update(HOME='/home/example', PATH='/nix/store/tools/bin')
        with tempfile.TemporaryDirectory(prefix='pantry-native-comp-', dir='/tmp') as directory:
            env = isolated_environment(inherited, Path(directory))
            self.assertEqual(env['HOME'], directory)
            self.assertEqual(env['XDG_DATA_HOME'], directory + '/data')
            self.assertEqual(env['PATH'], inherited['PATH'])
            self.assertFalse(any(value == '/tmp/real-desktop' for value in env.values()))
            self.assertEqual(env['XDG_CONFIG_DIRS'], directory + '/system-config')

    def test_cleanup_kills_descendant_after_group_leader_exits(self):
        self.check_cleanup(leader_exits=True)

    def test_cleanup_kills_descendant_ignoring_sigterm(self):
        self.check_cleanup(leader_exits=False)

    def test_unterminated_helper_reply_is_not_accepted_as_a_full_response(self):
        self.check_bad_reply('truncated', 'closed its response stream')

    def test_helper_reply_size_is_bounded_before_newline(self):
        self.check_bad_reply('x' * 65537 + '\n', 'response exceeds limit')

    def test_helper_budget_is_per_session_and_timeout_does_not_consume_the_reply(self):
        class ShortReplies(Session):
            HELPER_REPLY_TIMEOUT = .01

        with tempfile.TemporaryDirectory(prefix='pantry-native-comp-', dir='/tmp') as directory:
            root = Path(directory)
            session = ShortReplies(root, root, Path(sys.executable))
            process = session.launch([sys.executable, '-u', '-c',
                                      'import time; time.sleep(.2); print("ready",flush=True)'],
                                     'delayed-reply', stdout=subprocess.PIPE, text=True)
            try:
                with self.assertRaisesRegex(AssertionError, 'response timed out'):
                    session.line(process.stdout)
                self.assertEqual(Session.line(process.stdout), 'ready')
            finally:
                session.close(grace=.1)

    def check_bad_reply(self, reply, error):
        with tempfile.TemporaryDirectory(prefix='pantry-native-comp-', dir='/tmp') as directory:
            root = Path(directory)
            session = Session(root, root, Path(sys.executable))
            process = session.launch([sys.executable, '-c', f'import sys; sys.stdout.write({reply!r}); sys.stdout.flush()'],
                                     'reply', stdout=subprocess.PIPE, text=True)
            try:
                with self.assertRaisesRegex(AssertionError, error):
                    session.line(process.stdout)
            finally:
                session.close(grace=.1)

    def check_cleanup(self, leader_exits):
        with tempfile.TemporaryDirectory(prefix='pantry-native-comp-', dir='/tmp') as directory:
            root = Path(directory)
            session = Session(root, root, Path(sys.executable))
            child = 'import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); print("ready",flush=True); time.sleep(90)'
            leader = (
                'import subprocess,sys,time; '
                f'p=subprocess.Popen([sys.executable,"-c",{child!r}],stdout=subprocess.PIPE,text=True); '
                'assert p.stdout.readline().strip()=="ready"; print(p.pid,flush=True); '
                + ('sys.exit(0)' if leader_exits else 'time.sleep(90)')
            )
            process = session.launch([sys.executable, '-c', leader], 'cleanup',
                                     stdout=subprocess.PIPE, text=True)
            descendant = int(session.line(process.stdout))
            try:
                if leader_exits:
                    self.assertEqual(process.wait(timeout=5), 0)
                self.assertTrue(alive(descendant))
                session.close(grace=.1)
                deadline = time.monotonic() + 3
                while alive(descendant) and time.monotonic() < deadline:
                    time.sleep(.02)
                self.assertFalse(alive(descendant), 'fixture left a running descendant')
                self.assertIsNotNone(process.poll())
            finally:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                session.close(grace=.1)


if __name__ == '__main__':
    unittest.main()
