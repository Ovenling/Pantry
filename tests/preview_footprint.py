#!/usr/bin/env python3
"""Measure one Pantry daemon with the same mixed shelf before and after preview changes.

Run in the devenv --profile native-tests shell. All compositor, HTTP, and Pantry state is private.
"""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import threading
import time
import wave
import zipfile

from PIL import Image


def wait(predicate, label, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError(label)


def memory(pid):
    result = {}
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines()[1:]:
        key, _, value = line.partition(":")
        if key in ("Rss", "Pss", "Private_Clean", "Private_Dirty"):
            result[key] = round(int(value.split()[0]) / 1024, 2)
    return result


def sample(pid):
    time.sleep(2)
    values = [memory(pid) for _ in range(5)]
    return {key: sorted(value[key] for value in values)[2] for key in values[0]}


def idle_cpu_ms(pid):
    def ticks():
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()
        return int(fields[11]) + int(fields[12])

    before = ticks()
    time.sleep(1)
    return round((ticks() - before) * 1000 / os.sysconf("SC_CLK_TCK"), 1)


def mappings(pid):
    groups = {}
    path = None
    for line in Path(f"/proc/{pid}/smaps").read_text().splitlines():
        if re.match(r"^[0-9a-f]+-[0-9a-f]+ ", line):
            name = line.split(None, 5)[-1]
            if name.startswith("/nix/store/"):
                name = name.split("/")[3].split("-", 1)[-1].split("/", 1)[0]
            elif not name.startswith("[") and not name.startswith("/"):
                name = "anonymous"
            path = name
        elif line.startswith("Rss:"):
            groups[path] = groups.get(path, 0) + int(line.split()[1])
    return sorted(((name, round(kib / 1024, 2)) for name, kib in groups.items()),
                  key=lambda pair: pair[1], reverse=True)[:20]


def fixtures(root):
    cover = io.BytesIO()
    Image.new("RGB", (256, 256), "#e45428").save(cover, format="PNG")
    cover = cover.getvalue()
    (root / "cover.png").write_bytes(cover)
    audio = root / "tone.wav"
    with wave.open(str(audio), "wb") as output:
        output.setnchannels(1)
        output.setsampwidth(2)
        output.setframerate(8_000)
        # Alternating loud and quiet sections make a visible bar pattern.
        samples = bytearray()
        for i in range(8_000):
            amplitude = 15_000 if (i // 500) % 2 else 3_000
            samples.extend(int(amplitude if i % 2 else -amplitude).to_bytes(2, "little", signed=True))
        output.writeframes(samples)
    with tarfile.open(root / "three.tar.gz", "w:gz") as archive:
        for name in ("one.txt", "two.txt", "three.txt"):
            data = name.encode()
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    with zipfile.ZipFile(root / "two.zip", "w") as archive:
        archive.writestr("one.txt", "one")
        archive.writestr("two.txt", "two")
    with zipfile.ZipFile(root / "comic.cbz", "w") as archive:
        archive.writestr("001-cover.png", cover)
        archive.writestr("002-page.png", cover)
    with zipfile.ZipFile(root / "book.epub", "w") as archive:
        archive.writestr("META-INF/container.xml", """
          <container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
            <rootfiles><rootfile full-path="OEBPS/content.opf"
              media-type="application/oebps-package+xml"/></rootfiles>
          </container>""")
        archive.writestr("OEBPS/content.opf", """
          <package xmlns="http://www.idpf.org/2007/opf" version="3.0">
            <manifest><item id="cover" href="images/cover.png"
              media-type="image/png" properties="cover-image"/></manifest>
          </package>""")
        archive.writestr("OEBPS/images/cover.png", cover)
    return cover


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--label", required=True)
    parser.add_argument("--two-shelves", action="store_true")
    parser.add_argument("--arena-max", type=int)
    parser.add_argument("--egl-vendor")
    parser.add_argument("--hardware-gl", action="store_true")
    parser.add_argument("--window-size", metavar="WIDTHxHEIGHT")
    parser.add_argument("--extra-text", type=int, default=0)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix="pantry-preview-footprint-", dir="/tmp"))
    print("Artifacts:", root, flush=True)
    cover = fixtures(root)
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            body = (b'<html><head><link rel="icon" href="/favicon.png"></head></html>'
                    if self.path == "/page" else cover)
            self.send_response(200)
            self.send_header("Content-Type", "text/html" if self.path == "/page" else "image/png")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    url = f"http://127.0.0.1:{server.server_port}/page"
    env = dict(os.environ)
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK",
                "DBUS_SESSION_BUS_ADDRESS", "HYPRLAND_INSTANCE_SIGNATURE", "WAYLAND_DEBUG"):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"),
               XDG_CONFIG_HOME=str(root / "config"), XDG_CACHE_HOME=str(root / "cache"),
               DBUS_SESSION_BUS_ADDRESS=f"unix:path={root}/unused-bus",
               WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman",
               LIBGL_ALWAYS_SOFTWARE="1", LP_NUM_THREADS="2", PANTRY_PREVIEW_STATS="1")
    if args.arena_max:
        env["MALLOC_ARENA_MAX"] = str(args.arena_max)
    if args.egl_vendor:
        env["__EGL_VENDOR_LIBRARY_FILENAMES"] = args.egl_vendor
    if args.hardware_gl:
        env.pop("LIBGL_ALWAYS_SOFTWARE")
    config = root / "sway.conf"
    config.write_text("output HEADLESS-1 resolution 1600x1100\n"
                      "output * bg #264557 solid_color\n"
                      "default_border pixel 0\nxwayland disable\n"
                      "for_window [app_id=\"ing.ovenl.pantry\"] floating enable, move position 20 20\n")
    processes, logs = [], []

    def start(command, name):
        log = (root / f"{name}.log").open("wb")
        logs.append(log)
        process = subprocess.Popen(command, env=env, stdout=log, stderr=log)
        processes.append(process)
        return process

    def run(command):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=30).stdout

    def windows():
        tree = json.loads(run(["swaymsg", "-r", "-t", "get_tree"]))

        def visit(node):
            found = [node] if node.get("app_id") == "ing.ovenl.pantry" else []
            for child in node.get("nodes", []) + node.get("floating_nodes", []):
                found.extend(visit(child))
            return found

        return visit(tree)

    def resize_measure():
        if not args.window_size:
            return
        width, height = map(int, args.window_size.split("x", 1))
        window = next(node for node in windows() if node["name"].endswith("Measure"))
        run(["swaymsg", f'[con_id={window["id"]}] resize set {width} {height}'])
        wait(lambda: any(node["id"] == window["id"] and
                         node["rect"]["width"] == width and node["rect"]["height"] == height
                         for node in windows()), "requested window size")

    try:
        start(["sway", "--unsupported-gpu", "-c", str(config)], "sway")
        wait(lambda: list(root.glob("wayland-*.lock")) and list(root.glob("sway-ipc.*.sock")), "Sway")
        env["WAYLAND_DISPLAY"] = next(p.name[:-5] for p in root.glob("wayland-*.lock"))
        env["SWAYSOCK"] = str(next(root.glob("sway-ipc.*.sock")))
        daemon_command = [binary, "--daemon", "--managed-shelf", "Measure"]
        if args.two_shelves:
            daemon_command.extend(["--managed-shelf", "Second"])
        daemon = start(daemon_command, "pantry")
        wait(lambda: (root / "ing.ovenl.pantry" / "Measure.sock").exists(), "Pantry daemon")
        report = {"label": args.label, "binary": binary,
                  "binary_bytes": (Path(binary).parent / ".pantry-wrapped"
                                   if (Path(binary).parent / ".pantry-wrapped").exists()
                                   else Path(binary)).stat().st_size,
                  "hidden_empty_mib": sample(daemon.pid)}
        run([binary, "--shelf", "Measure", "show"])
        wait(lambda: len(windows()) == 1, "empty window")
        resize_measure()
        report["visible_empty_mib"] = sample(daemon.pid)
        report["visible_empty_idle_cpu_ms_per_second"] = idle_cpu_ms(daemon.pid)
        if args.two_shelves:
            run([binary, "--shelf", "Second", "show"])
            wait(lambda: len(windows()) == 2, "second empty window")
            report["two_visible_empty_mib"] = sample(daemon.pid)
        run([binary, "--shelf", "Measure", "hide"])
        wait(lambda: len(windows()) == int(args.two_shelves), "hidden window")
        files = [root / name for name in ("tone.wav", "three.tar.gz", "two.zip", "comic.cbz", "book.epub")]
        run([binary, "--shelf", "Measure", "add", "files", "--background", *map(str, files)])
        run([binary, "--shelf", "Measure", "add", "text", "--background", url])
        for index in range(args.extra_text):
            run([binary, "--shelf", "Measure", "add", "text", "--background",
                 f"Performance fixture item {index:02d}"])
        run([binary, "--shelf", "Measure", "show"])
        wait(lambda: len(windows()) == 1 + int(args.two_shelves), "populated window")
        resize_measure()
        log_path = root / "pantry.log"
        wait(lambda: max((int(x) for x in re.findall(r"Preview cache: \d+ bytes, (\d+) entries", log_path.read_text())), default=0) >= 6,
             "all six previews prepared")
        report["visible_mixed_mib"] = sample(daemon.pid)
        report["top_mappings_rss_mib"] = mappings(daemon.pid)
        matches = re.findall(r"Preview cache: (\d+) bytes, (\d+) entries", log_path.read_text())
        report["preview_cache_bytes"] = max(int(size) for size, _ in matches)
        run(["grim", str(root / "mixed.png")])
        run([binary, "--shelf", "Measure", "hide"])
        wait(lambda: len(windows()) == int(args.two_shelves), "populated window hidden")
        report["hidden_cached_mib"] = sample(daemon.pid)
        report["http_requests"] = requests
        (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps(report, indent=2), flush=True)
        run([binary, "--stop-daemon"])
        assert daemon.wait(timeout=10) == 0
    finally:
        server.shutdown()
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)
        for log in logs:
            log.close()


if __name__ == "__main__":
    main()
