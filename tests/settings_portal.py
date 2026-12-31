#!/usr/bin/env python3
"""Test-only XDG appearance portal on the fixture's private session bus."""
import asyncio
from pathlib import Path
import sys

from dbus_next import Variant
from dbus_next.aio import MessageBus
from dbus_next.service import ServiceInterface, method, signal


class Settings(ServiceInterface):
    def __init__(self):
        super().__init__("org.freedesktop.portal.Settings")
        self.scheme = 2

    @method()
    def ReadOne(self, namespace: 's', key: 's') -> 'v':
        assert namespace == "org.freedesktop.appearance" and key == "color-scheme"
        return Variant('u', self.scheme)

    @signal()
    def SettingChanged(self, namespace, key, value) -> 'ssv':
        return [namespace, key, value]


async def main(root):
    bus = await MessageBus().connect()
    settings = Settings()
    bus.export("/org/freedesktop/portal/desktop", settings)
    await bus.request_name("org.freedesktop.portal.Desktop")
    control = root / "portal-scheme"
    control.write_text("2")
    (root / "portal-ready").touch()
    while True:
        scheme = int(control.read_text())
        if scheme != settings.scheme:
            settings.scheme = scheme
            settings.SettingChanged("org.freedesktop.appearance", "color-scheme", Variant('u', scheme))
        await asyncio.sleep(0.05)


if __name__ == "__main__":
    asyncio.run(main(Path(sys.argv[1])))
