"""Guard the KWin control helper's private-session boundary."""

import unittest

import compositor_kwin


class KWinControlBoundary(unittest.TestCase):
    def test_refuses_inherited_desktop_bus_without_fixture_marker(self):
        with self.assertRaisesRegex(RuntimeError, "private compositor fixture"):
            compositor_kwin.assert_private({
                "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/user/1000/bus",
                "WAYLAND_DISPLAY": "wayland-1",
            })

    def test_refuses_marker_pointing_at_host_bus(self):
        with self.assertRaisesRegex(RuntimeError, "private compositor fixture"):
            compositor_kwin.assert_private({
                "PANTRY_PRIVATE_COMPOSITOR_TEST": "1",
                "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/user/1000/bus",
                "WAYLAND_DISPLAY": "wayland-1",
            })

    def test_private_fixture_address_is_accepted(self):
        compositor_kwin.assert_private({
            "PANTRY_PRIVATE_COMPOSITOR_TEST": "1",
            "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/pantry-native-comp-abcd/bus",
            "WAYLAND_DISPLAY": "pantry-plasma",
        })

    def test_mutating_operation_requires_a_specific_target(self):
        for action in ("focus", "close"):
            with self.subTest(action=action):
                with self.assertRaisesRegex(ValueError, "window ID or exact title"):
                    compositor_kwin.operation(action, None, None)


if __name__ == "__main__":
    unittest.main()
