#!/usr/bin/env python3
"""JPEG XL/AVIF/JPEG/WebP/PNG clipboard and file drops in a private Wayland session."""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import queue
from pathlib import Path
import tempfile
import threading
import time
import uuid

from PIL import Image

from compositor_session import PROJECT, Session

PAGE = b'''<!doctype html><meta charset="utf-8"><title>Pantry clipboard paste receiver</title>
<div contenteditable="true" autofocus>Paste a synthetic image here.</div><script>
fetch('/ready');
addEventListener('paste',async e=>{
 e.preventDefault();const files=[];
 for(const item of e.clipboardData.items){
  if(item.kind!=='file')continue;
  const file=item.getAsFile(),bytes=await file.arrayBuffer();
  const sha256=[...new Uint8Array(await crypto.subtle.digest('SHA-256',bytes))].map(b=>b.toString(16).padStart(2,'0')).join('');
  const entry={name:file.name,type:file.type,sha256};
  if(!['.jxl','.avif'].some(extension=>file.name.endsWith(extension))){
   const bitmap=await createImageBitmap(file);
   entry.width=bitmap.width;entry.height=bitmap.height;bitmap.close();
  }
  files.push(entry);
 }
 await fetch('/paste',{method:'POST',body:JSON.stringify(files)});
});</script>'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=PROJECT / 'target/debug/pantry')
    parser.add_argument('--driver', type=Path, default=PROJECT / 'target/debug/examples/input_driver')
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--renderer', choices=('cpu', 'glow'), default='cpu')
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix='pantry-native-comp-'))
    session = Session(root, args.output, args.driver.resolve())
    session.env['PANTRY_RENDERER'] = args.renderer
    binary = args.binary.resolve()
    result = dict(status='failed', runtime=str(root), checks=[])
    pasted, ready = queue.Queue(), threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.path == '/ready':
                ready.set()
                self.send_response(204)
                self.end_headers()
                return
            self.send_response(200)
            self.send_header('Content-Type', 'text/html; charset=utf-8')
            self.end_headers()
            self.wfile.write(PAGE)

        def do_POST(self):
            size = int(self.headers['Content-Length'])
            assert size <= 4096
            pasted.put(json.loads(self.rfile.read(size)))
            self.send_response(204)
            self.end_headers()

    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    def cli(*arguments):
        return session.run([str(binary), *arguments], check=True)

    def items(name='Images'):
        manifest = root / 'data/ing.ovenl.pantry' / name / 'manifest.json'
        return json.loads(manifest.read_text())['items'] if manifest.exists() else []

    def window(title):
        return next((w for w in session.windows() if w['title'] == title), None)

    def shelf():
        return session.wait(lambda: window('Pantry · Images'), 'Shelf did not appear')

    def peer(mode, path, mime='image/png'):
        tag = f'peer-{len(session.processes)}'
        env = session.env | {
            'GI_TYPELIB_PATH': session.env['PANTRY_TEST_GTK_TYPELIB_PATH'] + ':' + session.env.get('GI_TYPELIB_PATH', ''),
            'GDK_BACKEND': 'wayland', 'GSK_RENDERER': 'cairo',
        }
        process = session.launch(['gjs', '-m', str(PROJECT / 'tests/compositor_peer.js'),
                                  mode, str(path), mime], tag, env=env)
        session.wait(lambda: 'ready' in (args.output / (tag + '.log')).read_text(), 'Peer did not start')
        view = session.wait(lambda: window('Pantry native test peer'), 'Peer did not map')
        if mode == 'publish':
            def publish():
                if 'published' in (args.output / (tag + '.log')).read_text():
                    return True
                session.focus(view)
                session.key('c', ctrl=True)
                return False
            session.wait(publish, 'Peer did not publish')
        return process, view, args.output / (tag + '.log')

    def close_peer(process, view):
        session.close_window(view)
        process.wait(timeout=10)
        session.wait(lambda: not window('Pantry native test peer'), 'Peer did not close')

    def check(name):
        result['checks'].append(name)
        print('PASS:', name, flush=True)

    try:
        session.start('sway')
        session.launch(['chromium', '--user-data-dir=' + str(root / 'browser'), '--ozone-platform=wayland',
                        '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
                        '--disable-component-update', '--disable-sync', '--disable-extensions',
                        '--password-store=basic', '--disable-gpu', '--app=http://127.0.0.1:' + str(server.server_port)], 'browser')
        receiver = session.wait(lambda: window('Pantry clipboard paste receiver'), 'Browser paste receiver did not map')
        assert ready.wait(timeout=10), 'Browser paste receiver did not initialize'
        daemon = session.launch([str(binary), '--daemon', '--managed-shelf', 'Images'], 'daemon')
        session.wait(lambda: (root / 'ing.ovenl.pantry/Images.sock').exists(), 'Shelf IPC unavailable')
        cli('--shelf', 'Images', 'show')
        for name, format_, mode, color in [('jpg', 'JPEG', 'RGB', (180, 30, 60)),
                                            ('webp', 'WEBP', 'RGBA', (30, 90, 160, 80)),
                                            ('png', 'PNG', 'RGBA', (10, 160, 70, 85))]:
            stream = io.BytesIO()
            Image.new(mode, (24, 16), color).save(stream, format=format_)
            (root / ('image.' + name)).write_bytes(stream.getvalue())

        jxl = PROJECT / 'tests/fixtures/previews/jpeg-xl-alpha.jxl'
        (root / 'image.jxl').write_bytes(jxl.read_bytes())
        avif = PROJECT / 'tests/fixtures/previews/avif-alpha-rotated.avif'
        (root / 'image.avif').write_bytes(avif.read_bytes())

        # Publish each suffix of the priority list in reverse MIME order.
        offer = root / 'offer.json'
        formats = [('jxl', 'jxl'), ('avif', 'avif'), ('jpeg', 'jpg'), ('webp', 'webp'), ('png', 'png')]
        for index, (kind, suffix) in enumerate(formats):
            offer.write_text(json.dumps({f'image/{encoding}': str(root / f'image.{extension}')
                                         for encoding, extension in reversed(formats[index:])}))
            publisher, publisher_view, _ = peer('publish', offer)
            session.focus(shelf())
            session.key('v', ctrl=True)
            session.wait(lambda: len(items()) == index + 1, 'Native image paste failed')
            item = items()[-1]
            assert item['content']['kind'] == kind, item
            payload = root / 'data/ing.ovenl.pantry/Images/objects' / (uuid.UUID(item['id']).hex + '.' + suffix)
            expected = (root / ('image.' + suffix)).read_bytes()
            assert payload.read_bytes() == expected
            close_peer(publisher, publisher_view)
            session.focus(shelf())
            session.key('c', ctrl=True)
            session.wait(lambda: ('image/' + kind).encode() in session.run(['wl-paste', '--list-types']).stdout.splitlines(),
                         'Image clipboard offer was not published')
            cli('--shelf', 'Images', 'hide')
            assert session.run(['wl-paste', '--no-newline', '--type', 'image/' + kind], check=True).stdout == expected
            session.focus(receiver)
            session.key('v', ctrl=True)
            delivered = pasted.get(timeout=12)
            assert len(delivered) == 1 and delivered[0]['type'] == 'image/' + kind, delivered
            filename = delivered[0].pop('name')
            if kind != 'png':
                assert filename == 'pantry-image.' + suffix, filename
            assert delivered[0]['sha256'] == hashlib.sha256(expected).hexdigest()
            if kind not in ('jxl', 'avif'):
                assert (delivered[0]['width'], delivered[0]['height']) == (24, 16)
            png = session.run(['wl-paste', '--no-newline', '--type', 'image/png'], check=True).stdout
            with Image.open(io.BytesIO(png)) as decoded:
                if kind == 'jxl':
                    assert decoded.size == (3, 2) and decoded.getpixel((0, 0)) == (40, 160, 90, 80)
                elif kind == 'avif':
                    assert decoded.size == (4, 6)
                    assert decoded.getpixel((0, 0)) == (255, 0, 0, 255)
                    assert decoded.getpixel((0, 5)) == (0, 0, 255, 128)
                else:
                    with Image.open(io.BytesIO(expected)) as original_pixels:
                        assert decoded.convert('RGBA').tobytes() == original_pixels.convert('RGBA').tobytes()
            destination = root / ('received-' + suffix + '.png')
            consumer, consumer_view, _ = peer('clipboard', destination, 'image/png')
            session.focus(consumer_view)
            session.wait(lambda: destination.exists() and destination.read_bytes() == png,
                         'PNG-only GTK clipboard consumer did not receive the complete image')
            assert destination.read_bytes() == png
            close_peer(consumer, consumer_view)
            target_name = 'Roundtrip-' + suffix
            cli('--shelf', target_name, 'show')
            target = session.wait(lambda: window('Pantry · ' + target_name), 'Reimport target did not show')
            session.focus(target)
            session.key('v', ctrl=True)
            session.wait(lambda: len(items(target_name)) == 1, 'Copied image did not reimport')
            record = items(target_name)[0]
            assert record['content']['kind'] == kind, record
            imported = root / 'data/ing.ovenl.pantry' / target_name / 'objects' / (uuid.UUID(record['id']).hex + '.' + suffix)
            assert imported.read_bytes() == expected
            cli('--shelf', target_name, 'quit')
            cli('--shelf', 'Images', 'show')
            check(kind + '_native_paste_copy_and_hidden_owner_keep_exact_bytes')
            check(kind + '_pastes_original_file_in_chromium_and_png_in_a_png_only_native_receiver')

        before_drop = {item['id'] for item in items()}
        original = root / 'source #100% Ж.txt'
        original.write_bytes(b'original file bytes\x00\xff')
        folder = root / 'source folder'
        folder.mkdir()
        uri = root / 'files.uri'
        uri.write_text(original.as_uri() + '\r\n' + folder.as_uri() + '\r\n')
        source, source_view, source_log = peer('source', uri, 'text/uri-list')
        session.arrange_peer(source_view)
        source_view = session.wait(lambda: window('Pantry native test peer'), 'Source missing')
        session.focus(source_view)
        x, y = source_view['x'] + 120, source_view['y'] + 90
        session.point('move', max(1, x - 12), y)
        session.point('move', x, y)
        session.wait(lambda: 'pointer' in source_log.read_text(), 'GTK source did not receive the pointer')
        session.point('press')
        session.point('move', x + 35, y)
        session.wait(lambda: 'drag-begin' in source_log.read_text(), 'GTK source did not start its native drag')
        target = shelf()
        session.point('move', target['x'] + 320, target['y'] + 180)
        time.sleep(.3)
        session.point('release')
        session.wait(lambda: len(items()) == len(formats) + 2, 'Direct local file/folder drop failed')
        dropped = [item for item in items() if item['id'] not in before_drop]
        for item, path, directory in zip(dropped, [original, folder], [False, True], strict=True):
            assert item['content'] == dict(kind='reference', path=dict(unix=list(bytes(path))), directory=directory)
        assert original.read_bytes() == b'original file bytes\x00\xff' and folder.is_dir()
        session.focus(shelf())
        session.key('z', ctrl=True)
        session.wait(lambda: len(items()) == len(formats), 'File drop did not undo as one batch')
        assert {item['id'] for item in items()} == before_drop
        assert original.read_bytes() == b'original file bytes\x00\xff' and folder.is_dir()
        close_peer(source, source_view)
        check('direct_file_and_folder_drop_keeps_originals_and_undoes_as_one_batch')
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        daemon = session.launch([str(binary), '--daemon', '--managed-shelf', 'Images'], 'daemon-restored')
        session.wait(lambda: (root / 'ing.ovenl.pantry/Images.sock').exists(), 'Restored daemon did not start')
        cli('--shelf', 'Images', 'show')
        assert [item['content']['kind'] for item in items()] == [kind for kind, _ in formats]
        for index, (kind, suffix) in enumerate(formats):
            session.focus(shelf())
            session.key('Home')
            for _ in range(index):
                session.key('Right')
            session.key('c', ctrl=True)
            expected = (root / ('image.' + suffix)).read_bytes()
            session.wait(lambda: session.run(['wl-paste', '--no-newline', '--type', 'image/' + kind]).stdout == expected,
                         'Restored image copy changed the encoded bytes')
        check('jpeg_xl_avif_jpeg_webp_and_png_survive_daemon_restart')
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        result['status'] = 'passed'
    except Exception:
        (args.output / 'failure-windows.json').write_text(json.dumps(session.windows(), indent=2))
        session.screenshot('failure')
        raise
    finally:
        session.close()
        server.shutdown()
        server.server_close()
        (args.output / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    assert result['status'] == 'passed'


if __name__ == '__main__':
    main()
