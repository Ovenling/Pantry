"""Check the native host's framing and per-user registration in a temporary home."""

import argparse
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile


def test_host(binary, root):
    config = root / "config"
    runtime = root / "runtime"
    runtime.mkdir(mode=0o700)
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(config),
               XDG_RUNTIME_DIR=str(runtime), XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"))
    env.pop("CHROME_CONFIG_HOME", None)

    def run(*args, data=None):
        return subprocess.run([binary, *args], input=data, env=env, timeout=20, capture_output=True)

    def error_reply(data):
        result = run(data=data)
        assert result.returncode == 0, result.stderr.decode(errors="replace")
        size, = struct.unpack("=I", result.stdout[:4])
        assert size == len(result.stdout[4:]), result.stdout
        return json.loads(result.stdout[4:])

    assert binary.is_file(), "the desktop build must ship the native host"
    for data in [b"\x00", struct.pack("=I", 0), struct.pack("=I", 7) + b"{}"]:
        assert error_reply(data) == {"version": 2, "status": "error", "code": "invalid-request"}
    assert error_reply(struct.pack("=I", 32 * 1024 * 1024))["code"] == "too-large"
    wrong_version = b'{"version":1,"operation":"list-shelves"}'
    assert error_reply(struct.pack("=I", len(wrong_version)) + wrong_version)["code"] == "incompatible-version"

    chrome_id = "abcdefghijklmnopabcdefghijklmnop"
    firefox = root / ".mozilla/native-messaging-hosts/ing.ovenl.pantry.json"
    chrome = config / "google-chrome/NativeMessagingHosts/ing.ovenl.pantry.json"
    assert run("install", "--chrome-id", "*").returncode != 0
    assert not firefox.exists() and not chrome.exists()

    chrome.parent.mkdir(parents=True)
    chrome.write_text('{"name":"unrelated"}')
    assert run("install", "--chrome-id", chrome_id).returncode != 0
    assert chrome.read_text() == '{"name":"unrelated"}'
    assert not firefox.exists(), "a conflict should be checked before modifying either manifest"
    chrome.unlink()

    result = run("install", "--chrome-id", chrome_id)
    assert result.returncode == 0, result.stderr.decode(errors="replace")
    assert json.loads(firefox.read_text())["allowed_extensions"] == ["send_to_pantry@ovenl.ing"]
    assert json.loads(chrome.read_text())["allowed_origins"] == [f"chrome-extension://{chrome_id}/"]
    assert json.loads(chrome.read_text())["path"] == str(binary)
    before = (firefox.read_bytes(), chrome.read_bytes())
    assert run("install", "--chrome-id", chrome_id).returncode == 0
    assert (firefox.read_bytes(), chrome.read_bytes()) == before

    chrome.unlink()
    target = root / "foreign.json"
    target.write_bytes(before[1])
    chrome.symlink_to(target)
    assert run("uninstall").returncode != 0
    assert chrome.is_symlink() and target.read_bytes() == before[1] and firefox.exists()
    chrome.unlink()
    assert run("install", "--chrome-id", chrome_id).returncode == 0
    assert run("uninstall").returncode == 0
    assert run("uninstall").returncode == 0
    assert not firefox.exists() and not chrome.exists()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", required=True, type=Path)
    with tempfile.TemporaryDirectory(prefix="pantry-native-host-") as directory:
        test_host(parser.parse_args().host.resolve(), Path(directory))
    print("Native host framing, exact allowlists, conflicts, and removal passed")
