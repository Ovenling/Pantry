"""Verify NixOS, Home Manager, writable and saved defaults through Pantry's CLI."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib


def main(binary, generated):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        app = "ing.ovenl.pantry"
        user = root / "user" / app
        system = root / "system" / app
        vendor = root / "vendor" / app
        for directory in (user, system, vendor):
            directory.mkdir(parents=True)
        env = dict(
            os.environ,
            HOME=tmp, XDG_RUNTIME_DIR=tmp, XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"),
            XDG_CONFIG_HOME=str(user.parent),
            XDG_CONFIG_DIRS=f"{system.parent}:{vendor.parent}",
        )
        system_file = system / "config.nix.toml"
        system_file.symlink_to(generated)
        (vendor / "config.nix.toml").write_text(
            'theme = "plain"\n[animation]\nitems = false\n[pantries."Work Shelf"]\nrow_width = 160\n'
        )
        (system / "config.toml").write_text("invalid = true\n")

        def run(*args):
            result = subprocess.run([binary, *args], text=True, capture_output=True,
                                    timeout=15, env=env)
            assert result.returncode == 0, result.stderr
            return result.stdout

        def defaults():
            return tomllib.loads(run("config", "show", "--global"))

        def work():
            return tomllib.loads(run("--shelf", "Work Shelf", "config", "show"))

        assert tomllib.loads(system_file.read_text())["global_shortcuts"] == {"toggle": ["Ctrl+Alt+J"]}
        assert defaults()["theme"] == "dracula"
        assert defaults()["animation"] == {"items": False, "shelf": False}
        assert defaults()["view"]["mode"] == "rows"
        assert work()["view"]["row_width"] == 240
        assert work()["imports"]["avoid_duplicates"]
        managed = user / "config.nix.toml"
        managed.write_text('theme = "darcula"\n[pantries."Work Shelf"]\nrow_width = 256\n')
        assert defaults()["theme"] == "darcula"
        assert work()["view"]["row_width"] == 256
        assert work()["view"]["grouping"] == "color"
        writable = user / "config.toml"
        writable.write_text('[pantries."Work Shelf"]\nrow_width = 288\n')
        run("config", "set", "--global", "theme", "plain")
        assert defaults()["theme"] == "plain"
        assert work()["view"]["row_width"] == 288
        run("--shelf", "Work Shelf", "config", "set", "view.row_width", "320")
        assert work()["view"]["row_width"] == 320
        assert "animation" not in tomllib.loads(writable.read_text())
        assert not defaults()["animation"]["shelf"]
        assert managed.read_text().startswith('theme = "darcula"')
        assert system_file.is_symlink()
        assert tomllib.loads(system_file.read_text())["theme"] == "dracula"


if __name__ == "__main__":
    main(*sys.argv[1:])
