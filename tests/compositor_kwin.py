"""Bounded KWin scripting controls for the private native compositor fixture."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile
import uuid


def assert_private(env):
    if (env.get("PANTRY_PRIVATE_COMPOSITOR_TEST") != "1"
            or not env.get("DBUS_SESSION_BUS_ADDRESS", "").startswith(
                "unix:path=/tmp/pantry-native-comp-")
            or not env.get("WAYLAND_DISPLAY")):
        raise RuntimeError("KWin controls require a private compositor fixture")


WINDOWS = """
return workspace.windowList().map(function (w) {
    var g = w.frameGeometry;
    return {id: String(w.internalId), pid: w.pid, title: w.caption,
            app: w.resourceClass, native: String(w).indexOf("X11Window") < 0,
            x: g.x, y: g.y, width: g.width, height: g.height,
            focused: w.active, above: w.keepAbove, sticky: w.onAllDesktops,
            no_border: w.noBorder, desktops: w.desktops.map(function (d) {return d.id;})};
});
"""


def operation(action, window_id, title):
    if action == "windows":
        return WINDOWS
    if not window_id and title is None:
        raise ValueError("KWin action requires a window ID or exact title")
    predicate = ("String(w.internalId) === " + json.dumps(window_id)
                 if window_id else "w.caption === " + json.dumps(title))
    mutate = "workspace.activeWindow = w;" if action == "focus" else "w.closeWindow();"
    return ("var matches = workspace.windowList().filter(function (w) { return "
            + predicate + "; }); if (matches.length !== 1) "
            + "throw new Error('Expected exactly one matching KWin window'); "
            + "var w = matches[0]; " + mutate + "return true;")


async def evaluate(source, timeout=2.0):
    """Run one temporary script, authenticate its JSON callback, then unload it."""
    from dbus_next import Message, MessageType
    from dbus_next.aio import MessageBus

    assert_private(os.environ)
    bus = await asyncio.wait_for(MessageBus().connect(), timeout)
    name = "pantry_native_test_" + uuid.uuid4().hex
    callback_path = "/ing/ovenl/pantry/test/" + name
    callback_interface = "ing.ovenl.pantry.Test"
    response = asyncio.get_running_loop().create_future()

    async def call(path, interface, member, signature="", body=None, destination="org.kde.KWin"):
        reply = await asyncio.wait_for(bus.call(Message(
            destination=destination, path=path, interface=interface,
            member=member, signature=signature, body=body or [])), timeout)
        if reply.message_type == MessageType.ERROR:
            raise RuntimeError(f"KWin {member}: {reply.error_name}: {reply.body}")
        return reply.body

    try:
        owner = (await call("/org/freedesktop/DBus", "org.freedesktop.DBus",
                            "GetNameOwner", "s", ["org.kde.KWin"],
                            "org.freedesktop.DBus"))[0]

        def receive(message):
            if (message.message_type == MessageType.METHOD_CALL
                    and message.path == callback_path
                    and message.interface == callback_interface
                    and message.member == "Reply" and message.sender == owner
                    and message.signature == "s"):
                if not response.done():
                    response.set_result(message.body[0])
                return Message.new_method_return(message)
            return None

        bus.add_message_handler(receive)
        script = """(function () {
            var result;
            try { result = {ok: true, value: (function () { %s })()}; }
            catch (error) { result = {ok: false, error: String(error)}; }
            callDBus(%s, %s, %s, "Reply", JSON.stringify(result));
        })();""" % (source, json.dumps(bus.unique_name),
                     json.dumps(callback_path), json.dumps(callback_interface))
        with tempfile.TemporaryDirectory(prefix="pantry-kwin-test-") as directory:
            path = Path(directory) / "request.js"
            path.write_text(script)
            path.chmod(0o600)
            try:
                identifier = (await call("/Scripting", "org.kde.kwin.Scripting",
                                         "loadScript", "ss", [str(path), name], owner))[0]
                if identifier < 0:
                    raise RuntimeError("KWin refused the temporary script")
                await call(f"/Scripting/Script{identifier}", "org.kde.kwin.Script",
                           "run", destination=owner)
                payload = await asyncio.wait_for(response, timeout)
                if len(payload) > 1024 * 1024:
                    raise RuntimeError("KWin test response exceeds limit")
                result = json.loads(payload)
                if not result.get("ok"):
                    raise RuntimeError(result.get("error", "KWin test script failed"))
                return result.get("value")
            finally:
                await call("/Scripting", "org.kde.kwin.Scripting", "unloadScript",
                           "s", [name], owner)
    finally:
        bus.disconnect()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("windows", "focus", "close", "eval"))
    parser.add_argument("target", nargs="?")
    parser.add_argument("--title", help="exact caption for focus/close")
    parser.add_argument("--timeout", type=float, default=2.0)
    args = parser.parse_args()
    if args.action == "eval":
        if args.target is None:
            parser.error("eval requires a JavaScript expression")
        source = "return (" + args.target + ");"
    else:
        source = operation(args.action, args.target, args.title)
    print(json.dumps(asyncio.run(evaluate(source, args.timeout))))


if __name__ == "__main__":
    main()
