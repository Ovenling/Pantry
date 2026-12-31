#!/usr/bin/env python3
"""Exercise item actions with real native input in a private Sway session.

All shelves, clipboard owners, D-Bus services, and files belong to the fixture.
Pass an external --output directory for logs, pinned binaries, and screenshots.
"""
import argparse
import ast
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import traceback
from urllib.parse import unquote_to_bytes, urlsplit
import uuid

from PIL import Image

from compositor_session import PROJECT, Session
from compositors import pin_executable
from settings_native_driver import Accessibility

TEXT = 'text/plain;charset=utf-8'
ITEMS = 'application/x-pantry-items-v1'


def accessibility(session):
    launcher = session.env['PANTRY_TEST_AT_SPI_LAUNCHER']
    session.launch([launcher, '--launch-immediately', '--a11y=1', '--screen-reader=1'], 'a11y-bus')

    def address():
        result = session.run(['gdbus', 'call', '--session', '--dest', 'org.a11y.Bus',
                              '--object-path', '/org/a11y/bus', '--method', 'org.a11y.Bus.GetAddress'], text=True)
        return ast.literal_eval(result.stdout)[0] if not result.returncode else None

    bus = session.wait(address, 'Private accessibility bus did not start')
    session.env['AT_SPI_BUS_ADDRESS'] = bus
    session.launch([str(Path(launcher).parent / 'at-spi2-registryd')], 'a11y-registry')
    driver = Accessibility.__new__(Accessibility)
    driver.root, driver.env, driver.address, driver.backend = session.report, session.env, bus, 'wayland'
    driver.nodes = []
    driver.run = lambda command, check=True: session.run(command, check=check, text=True)
    driver.wait = session.wait
    return driver


def qualify(report, binary, driver, renderer):
    root = Path(tempfile.mkdtemp(prefix='pantry-native-items-', dir='/tmp'))
    session = Session(root, report, driver)
    session.env.update(PANTRY_RENDERER=renderer, PANTRY_PREVIEW_STATS='1')
    data = root / 'data/ing.ovenl.pantry'
    result = dict(status='failed', runtime=str(root), renderer=renderer, checks=[], screenshots=[])
    clipboard_serial = 0

    def cli(*args, input=None):
        response = session.run([str(binary), *args], input=input)
        with (report / 'commands.jsonl').open('a') as log:
            log.write(json.dumps(dict(args=args, returncode=response.returncode,
                                      stdout=response.stdout.decode(errors='replace'),
                                      stderr=response.stderr.decode(errors='replace'))) + '\n')
        assert response.returncode == 0, (args, response.stdout, response.stderr)
        return response.stdout

    def shelf(name, *args, input=None):
        return cli('--shelf', name, *args, input=input)

    def items(name):
        path = data / name / 'manifest.json'
        return json.loads(path.read_text())['items'] if path.exists() else []

    def payloads(name):
        payload = []
        for item in items(name):
            content = item['content']
            kind = content['kind']
            if kind == 'reference':
                payload.append((kind, bytes(content['path']['unix']), content['directory']))
            else:
                extension = 'png' if kind == 'png' else 'txt'
                path = data / name / 'objects' / (uuid.UUID(item['id']).hex + '.' + extension)
                payload.append((kind, path.read_bytes()))
        return payload

    def ids(name):
        return [item['id'] for item in items(name)]

    def count(name, expected):
        session.wait(lambda: len(items(name)) == expected, f'{name}: expected {expected} saved items')

    def window(name):
        return next((w for w in session.windows() if w['title'] == 'Pantry · ' + name), None)

    def visible():
        return {w['title'] for w in session.windows() if w['app'] == 'ing.ovenl.pantry'}

    def show(name):
        shelf(name, 'show')
        settled = None

        def ready():
            nonlocal settled
            w = window(name)
            if not w or not w['above']:
                settled = None
                return None
            geometry = (w['id'], w['width'], w['height'])
            if settled is None or settled[0] != geometry:
                settled = (geometry, time.monotonic())
            # Pantry acknowledges its first floating size over 100 ms. Wait
            # for that transition before issuing a competing manual resize.
            return w if time.monotonic() - settled[1] >= .25 else None

        w = session.wait(ready, f'{name}: floating window did not settle')
        try:
            session.place(w, 50, 50)
        except subprocess.CalledProcessError as error:
            raise AssertionError(dict(window=w, current=session.windows(),
                                      stdout=error.stdout.decode(errors='replace'),
                                      stderr=error.stderr.decode(errors='replace'))) from error
        session.resize(w, 640, 400)
        session.focus(window(name))
        return window(name)

    def hide(name):
        shelf(name, 'hide')
        session.wait(lambda: window(name) is None, f'{name}: window did not hide')

    def screenshot(name, client=None):
        # Accessibility updates precede the corresponding surface buffer commit.
        time.sleep(.25)
        session.screenshot(name)
        if client:
            with Image.open(report / (name + '.png')) as image:
                image.crop((client['x'], client['y'], client['x'] + client['width'],
                            client['y'] + client['height'])).save(report / (name + '.png'))
        result['screenshots'].append(name + '.png')

    def check(name):
        result['checks'].append(name)
        manifests = {path.parent.name: json.loads(path.read_text())
                     for path in data.glob('*/manifest.json')}
        (report / ('manifests-' + name + '.json')).write_text(json.dumps(manifests, indent=2) + '\n')
        print('PASS:', name, flush=True)

    def click_node(node):
        session.wait(lambda: a11y.enabled(node), 'Native control remained disabled')
        # Wayland clients cannot report global window origins. Resolve window-
        # relative accessibility bounds against our compositor's actual geometry.
        (x, y, width, height), = a11y.call(node, 'org.a11y.atspi.Component.GetExtents', 1)
        assert width > 0 and height > 0, (node, x, y, width, height)
        focused = next(w for w in session.windows() if w.get('focused'))
        x, y = x + focused['x'], y + focused['y']
        with (report / 'clicks.jsonl').open('a') as log:
            log.write(json.dumps(dict(node=node, name=a11y.name(node), x=x, y=y,
                                      width=width, height=height)) + '\n')
        session.point('move', x + width / 2, y + height / 2)
        session.point('press')
        session.point('release')

    def click(name):
        # Egui includes shortcut text (or its empty separating space) in menu names.
        click_node(a11y.find(name, 'org.a11y.atspi.Action', prefix=True))

    def has_label(name, prefix=False):
        return any(node['name'].startswith(name) if prefix else node['name'] == name
                   for node in a11y.scan())

    def item_geometry(width, height):
        def settled():
            node = a11y.find('Missing file:', 'org.a11y.atspi.Component', prefix=True)
            (_, _, actual_width, actual_height), = a11y.call(node, 'org.a11y.atspi.Component.GetExtents', 1)
            return abs(actual_width - width) <= 2 and abs(actual_height - height) <= 2
        session.wait(settled, f'Item geometry did not settle to {width}×{height}')
        result.setdefault('verified_item_geometry', []).append([width, height])

    def menu(name, command, index=0):
        session.focus(window(name))
        w = window(name)
        session.point('move', w['x'] + 88 + index * 156, w['y'] + 112)
        session.point('right-press')
        session.point('right-release')
        click(command)

    def transfer(name, moving, destination, capture=None):
        session.key('a', ctrl=True)
        menu(name, 'Move to shelf…' if moving else 'Copy to shelf…')
        a11y.find(destination, 'org.a11y.atspi.Action')
        if capture:
            screenshot(capture)
        click(destination)
        click('Move' if moving else 'Copy')

    def clipboard(mime):
        response = session.run(['wl-paste', '-n', '-t', mime])
        return response.stdout if response.returncode == 0 else None

    def publish_text(text):
        nonlocal clipboard_serial
        clipboard_serial += 1
        owner = session.launch(['wl-copy', '--foreground', '--type', TEXT],
                               f'clipboard-{clipboard_serial}', stdin=subprocess.PIPE)
        owner.stdin.write(text.encode())
        owner.stdin.close()
        session.wait(lambda: clipboard(TEXT) == text.encode(), 'Private clipboard publisher did not own text')

    def path_field():
        def find():
            for node in a11y.scan():
                if node['role'] == 79:
                    interfaces = a11y.call(node['node'], 'org.a11y.atspi.Accessible.GetInterfaces', check=False)
                    if interfaces and 'org.a11y.atspi.Text' in interfaces[0]:
                        return node['node']
            return None
        return session.wait(find, 'Replacement path field was not accessible')

    def enter_path(path):
        field = path_field()
        click_node(field)
        publish_text(str(path))
        session.key('a', ctrl=True)
        session.key('v', ctrl=True)
        session.wait(lambda: a11y.call(field, 'org.a11y.atspi.Text.GetText', 0, -1)[0] == str(path),
                     'Native paste did not enter the replacement path')

    try:
        session.start('sway')
        a11y = accessibility(session)
        cli('config', 'set', '--global', 'animation.shelf', 'false')
        cli('config', 'set', '--global', 'animation.items', 'false')
        daemon = session.launch([str(binary), '--daemon', '--managed-shelf', 'Source',
                                 '--managed-shelf', 'Hidden'], 'pantry')
        session.wait(lambda: (root / 'ing.ovenl.pantry/Source.sock').is_socket(), 'Source did not become resident')
        shelf('Stopped', 'new', '--background')
        shelf('Stopped', 'quit')
        session.wait(lambda: not (root / 'ing.ovenl.pantry/Stopped.sock').exists(), 'Stopped destination remained resident')
        text = ['  first note\nwith whitespace \n', 'https://example.org/a%20b?q=raw#part', 'last note']
        shelf('Source', 'add', '--background', 'text', '--', *text)
        count('Source', 3)
        show('Source')
        session.key('Home')
        session.key('a', ctrl=True)
        session.key('c', ctrl=True)
        session.wait(lambda: clipboard(TEXT) == '\n'.join(text).encode(), 'Ctrl+A/C did not copy exact ordered text')
        formats = session.run(['wl-paste', '--list-types'], check=True).stdout.decode().splitlines()
        assert ITEMS in formats and 'text/uri-list' not in formats, formats
        check('selection_text_copy_exact')

        source_ids, source_payloads = ids('Source'), payloads('Source')
        window_names = visible()
        menu('Source', 'Copy to shelf…')
        a11y.find('Hidden', 'org.a11y.atspi.Action')
        session.key('Delete')
        assert ids('Source') == source_ids, 'Delete reached the shelf behind its destination dialog'
        session.key('Escape')
        session.wait(lambda: not has_label('Copy to shelf'), 'Escape did not dismiss the destination dialog')
        assert visible() == window_names and ids('Source') == source_ids, 'Dialog Escape hid or changed its shelf'
        transfer('Source', False, 'Hidden', 'destination-picker')
        session.wait(lambda: payloads('Hidden') == source_payloads, 'Copy to hidden destination did not persist exact contents')
        assert ids('Source') == source_ids and visible() == window_names
        assert set(ids('Hidden')).isdisjoint(source_ids)
        check('copy_to_hidden_preserves_source_and_visibility')

        transfer('Source', True, 'Stopped')
        session.wait(lambda: payloads('Stopped') == source_payloads and not items('Source'),
                     'Move did not save the stopped destination and remove the source')
        assert visible() == window_names, 'Move changed shelf visibility'
        session.key('z', ctrl=True)
        session.wait(lambda: ids('Source') == source_ids, 'Move undo did not restore the source selection')
        assert payloads('Stopped') == source_payloads and visible() == window_names
        check('move_to_stopped_and_source_undo')
        hide('Source')

        shelf('Duplicates', 'new', '--background')
        shelf('Duplicates', 'config', 'set', 'imports.avoid_duplicates', 'true')
        shelf('Duplicates', 'add', '--background', 'text', '--', 'duplicate', 'duplicate', 'other')
        count('Duplicates', 2)
        deduplicated = ids('Duplicates')
        shelf('Duplicates', 'add', '--background', 'text', '--', 'duplicate')
        assert ids('Duplicates') == deduplicated
        shelf('Duplicates', 'config', 'set', 'imports.avoid_duplicates', 'false')
        shelf('Duplicates', 'add', '--background', 'text', '--', 'duplicate')
        count('Duplicates', 3)
        assert ids('Duplicates')[:2] == deduplicated
        check('duplicate_suppression_toggle')

        original = root / 'Original #1.bin'
        original.write_bytes(b'original\x00\xffbytes')
        original_folder = root / 'Original folder'
        original_folder.mkdir()
        image_bytes = io.BytesIO()
        Image.new('RGBA', (24, 16), (38, 185, 122, 255)).save(image_bytes, format='PNG')
        png = image_bytes.getvalue()
        shelf('Mixed', 'new', '--background')
        shelf('Mixed', 'add', '--background', 'text', '--', 'exact note\nwith whitespace \n')
        shelf('Mixed', 'add', '--background', 'files', str(original), str(original_folder))
        shelf('Mixed', 'add', '--background', input=png)
        count('Mixed', 4)
        expected = payloads('Mixed')
        show('Mixed')
        session.key('a', ctrl=True)
        session.key('c', ctrl=True)
        hide('Mixed')
        session.wait(lambda: clipboard('text/uri-list') is not None, 'Mixed copy did not publish native files while hidden')
        uris = clipboard('text/uri-list').decode().splitlines()
        paths = [Path(os.fsdecode(unquote_to_bytes(urlsplit(uri).path))) for uri in uris]
        assert len(paths) == 3 and paths[:2] == [original, original_folder], uris
        assert clipboard(TEXT) == expected[0][1] and paths[2].read_bytes() == png
        assert paths[2].parent.stat().st_mode & 0o777 == 0o700
        assert clipboard(ITEMS) is not None
        shelf('Pasted', 'new', '--background')
        show('Pasted')
        session.key('v', ctrl=True)
        session.wait(lambda: payloads('Pasted') == expected, 'Mixed paste did not preserve owned image/text and original references')
        publish_text('replace the group clipboard')
        session.wait(lambda: not paths[2].exists(), 'Released mixed clipboard staging remained')
        assert payloads('Pasted') == expected and original.read_bytes() == b'original\x00\xffbytes'
        session.key('Home')
        session.key('c', ctrl=True)
        session.wait(lambda: clipboard(TEXT) == expected[0][1], 'Pasted note was not usable after clipboard replacement')
        check('mixed_clipboard_owned_paste_survives_replacement_and_hide')
        hide('Pasted')

        missing_file, missing_folder = root / 'Missing file.txt', root / 'Missing folder'
        missing_file.write_text('original reference')
        missing_folder.mkdir()
        shelf('Repair', 'new', '--background')
        shelf('Repair', 'add', '--background', 'files', str(missing_file), str(missing_folder))
        count('Repair', 2)
        missing_ids = ids('Repair')
        missing_file.unlink()
        missing_folder.rmdir()
        show('Repair')
        session.wait(lambda: has_label('Missing file:', True) and has_label('Missing folder:', True),
                     'Unavailable file and folder were not marked')
        shelf('Repair', 'config', 'set', 'view.square_size', '64')
        session.resize(window('Repair'), 200, 200)
        item_geometry(64, 64)
        screenshot('missing-small-squares')
        shelf('Repair', 'config', 'set', 'theme', 'darcula')
        shelf('Repair', 'config', 'set', 'view.mode', 'rows')
        shelf('Repair', 'config', 'set', 'view.row_width', '160')
        item_geometry(160, 42)
        screenshot('missing-small-rows-darcula')
        shelf('Repair', 'config', 'set', 'view.mode', 'squares')
        shelf('Repair', 'config', 'set', 'view.square_size', '140')
        session.resize(window('Repair'), 640, 400)
        session.focus(window('Repair'))
        menu('Repair', 'Locate replacement…')
        a11y.find('Locate replacement')
        screenshot('repair-dialog')
        session.key('Delete')
        assert ids('Repair') == missing_ids, 'Delete reached the shelf behind its repair dialog'
        session.key('Escape')
        session.wait(lambda: not has_label('Locate replacement'), 'Escape did not dismiss repair')
        assert window('Repair') and ids('Repair') == missing_ids
        check('missing_badges_and_modal_keyboard_isolation')

        replacement_file, replacement_folder = root / 'Replacement file.txt', root / 'Replacement folder'
        replacement_file.write_bytes(b'new original bytes')
        replacement_folder.mkdir()
        for index, replacement in [(0, replacement_file), (1, replacement_folder)]:
            menu('Repair', 'Locate replacement…', index)
            enter_path(replacement)
            screenshot('repair-path-file' if index == 0 else 'repair-path-folder')
            click('Replace')
            session.wait(lambda: ids('Repair')[index] != missing_ids[index], 'Replacement did not create a fresh item ID')
            current = payloads('Repair')
            assert current[index] == ('reference', os.fsencode(replacement), bool(index))
            assert len(current) == 2 and ids('Repair')[1 - index] == missing_ids[1 - index]
            session.key('z', ctrl=True)
            session.wait(lambda: ids('Repair') == missing_ids, 'Replacement undo did not restore order and immutable IDs')
            session.wait(lambda: has_label('Missing file:', True) and has_label('Missing folder:', True),
                         'Undo did not restore missing markers')
        assert replacement_file.read_bytes() == b'new original bytes' and replacement_folder.is_dir()
        check('file_and_folder_repair_with_undo')
        missing_file.write_text('returned reference')
        missing_folder.mkdir()
        hide('Repair')
        show('Repair')
        session.wait(lambda: not has_label('Missing file:', True) and not has_label('Missing folder:', True),
                     'Returned references remained marked missing after reopen')
        assert ids('Repair') == missing_ids
        screenshot('references-returned')
        check('returned_reference_revalidation')
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0

        # Reopen an owned synthetic snapshot with the visual reference's exact
        # missing path. No file at that path is created, changed or removed.
        manifest_path = data / 'Repair/manifest.json'
        manifest = json.loads(manifest_path.read_text())
        manifest['items'] = [manifest['items'][0]]
        manifest['items'][0]['content']['path'] = {
            'unix': list(b'/tmp/pantry-drag-2543397-1/image-2.png')}
        manifest_path.write_text(json.dumps(manifest) + '\n')
        daemon = session.launch([str(binary), '--daemon', '--managed-shelf', 'Repair'], 'pantry-design')
        session.wait(lambda: (root / 'ing.ovenl.pantry/Repair.sock').is_socket(), 'Design shelf did not become resident')
        show('Repair')
        session.resize(window('Repair'), 630, 392)
        session.wait(lambda: has_label('Missing file:', True), 'Design reference was not marked missing')
        menu('Repair', 'Locate replacement…')
        browse = a11y.find('Browse…', 'org.a11y.atspi.Action')
        session.wait(lambda: bool(a11y.call(browse, 'org.a11y.atspi.Accessible.GetState')[0][0] & (1 << 12)),
                     'Browse did not receive initial focus')
        screenshot('locate-dark', window('Repair'))
        assert not a11y.enabled(a11y.find('Replace', 'org.a11y.atspi.Action'))
        shelf('Repair', 'config', 'set', 'theme', 'plain')
        screenshot('locate-light', window('Repair'))
        session.resize(window('Repair'), 200, 200)
        screenshot('locate-minimum-light', window('Repair'))
        shelf('Repair', 'config', 'set', 'theme', 'darcula')
        screenshot('locate-minimum-dark', window('Repair'))
        geometry = {}
        for label in ('Browse…', 'Cancel', 'Replace'):
            node = a11y.find(label, 'org.a11y.atspi.Action')
            (x, y, width, height), = a11y.call(node, 'org.a11y.atspi.Component.GetExtents', 1)
            assert x >= 0 and y >= 0 and x + width <= 200 and y + height <= 200, (label, x, y, width, height)
            geometry[label] = (x, y, width, height)
        (report / 'locate-minimum-geometry.json').write_text(json.dumps(geometry, indent=2) + '\n')
        session.key('Escape')
        session.wait(lambda: not has_label('Locate replacement'), 'Minimum dialog did not dismiss')
        check('locate_selected_design_initial_focus_and_minimum_dark_light_layouts')

        # Exercise the actual Browse control on the owned bus without a portal:
        # the chooser error must retain the manual-entry recovery route.
        session.resize(window('Repair'), 630, 392)
        menu('Repair', 'Locate replacement…')
        click('Browse…')
        session.wait(lambda: has_label('Native file chooser:', True), 'Picker failure was not shown')
        screenshot('locate-picker-error', window('Repair'))
        enter_path(replacement_file)
        screenshot('locate-ready', window('Repair'))
        click('Replace')
        session.wait(lambda: payloads('Repair') == [('reference', os.fsencode(replacement_file), False)],
                     'Picker failure prevented manual replacement')
        assert replacement_file.read_bytes() == b'new original bytes'
        check('locate_picker_failure_retains_manual_repair')
        hide('Repair')

        # Put the only matching text on the second line and past the first viewport.
        target = 'Saved snippet\nThe unique needle is on this line.'
        initial = [f'Unrelated note {i}' for i in range(20)] + [target]
        shelf('Find Test', 'new', '--background')
        for start in range(0, len(initial), 7):
            batch = initial[start:start + 7]
            shelf('Find Test', 'add', '--background', 'text', '--', *batch)
            count('Find Test', start + len(batch))
        show('Find Test')
        session.key('Home')
        original_ids = ids('Find Test')
        publish_text('UNIQUE NEEDLE')
        session.key('f', ctrl=True)
        search = a11y.find('Find in shelf', 'org.a11y.atspi.Text')
        session.key('v', ctrl=True)
        session.wait(
            lambda: a11y.call(search, 'org.a11y.atspi.Text.GetText', 0, -1)[0] == 'UNIQUE NEEDLE',
            'Native paste did not go to Find',
        )
        session.key('Return')
        session.key('c', ctrl=True)
        session.wait(lambda: clipboard(TEXT) == target.encode(), 'Find did not select the full-text match')
        assert ids('Find Test') == original_ids
        session.key('f', ctrl=True)
        a11y.find('Find in shelf', 'org.a11y.atspi.Text')
        session.key('Escape')
        session.wait(lambda: not has_label('Find in shelf'), 'Escape did not close Find')
        assert window('Find Test'), 'Escape hid the shelf behind Find'
        check('find_native_paste_selects_match_without_changing_order')

        session.key('space')
        a11y.find('Quick Look')
        a11y.find(target)
        screenshot('quick-look-text', window('Find Test'))
        session.key('Escape')
        session.wait(lambda: not has_label('Quick Look'), 'Escape did not close Quick Look')
        assert window('Find Test') and ids('Find Test') == original_ids
        session.key('space')
        click('Close Quick Look')
        session.wait(lambda: not has_label('Quick Look'), 'Close button did not dismiss Quick Look')
        assert window('Find Test') and ids('Find Test') == original_ids
        check('quick_look_previews_full_text_and_escape_returns_to_shelf')
        hide('Find Test')

        # Detect both a center crop and a preview clipped by the loading area's height.
        wide_image = Image.new('RGB', (192, 108), (16, 200, 16))
        wide_image.paste((240, 10, 10), (0, 0, 32, 108))
        wide_image.paste((10, 10, 240), (160, 0, 192, 108))
        wide_image.paste((240, 220, 10), (32, 96, 160, 108))
        wide_png = io.BytesIO()
        wide_image.save(wide_png, format='PNG')
        shelf('Image Preview', 'new', '--background')
        shelf('Image Preview', 'add', '--background', input=wide_png.getvalue())
        count('Image Preview', 1)
        show('Image Preview')
        session.key('Home')
        session.key('space')
        a11y.find('Quick Look')
        a11y.find('Image preview')
        a11y.find('192 × 108', prefix=True)
        screenshot('quick-look-wide-image', window('Image Preview'))
        with Image.open(report / 'quick-look-wide-image.png') as image:
            colors = image.convert('RGB').getcolors(image.width * image.height)
        assert sum(n for n, (r, g, b) in colors if r > 200 and g < 40 and b < 40) > 100, 'Left image edge was cropped'
        assert sum(n for n, (r, g, b) in colors if b > 200 and r < 40 and g < 40) > 100, 'Right image edge was cropped'
        assert sum(n for n, (r, g, b) in colors if r > 200 and g > 200 and b < 40) > 100, 'Bottom image edge was cropped'
        session.key('space')
        session.wait(lambda: not has_label('Quick Look'), 'Space did not close Quick Look')
        hide('Image Preview')
        check('quick_look_keeps_both_edges_of_wide_images')

        shelf('Drop Target', 'new', '--background')
        shelf('Drop Source', 'new', '--background')
        shelf('Drop Target', 'add', '--background', 'text', '--', 'first', 'last')
        shelf('Drop Source', 'add', '--background', 'text', '--', 'inserted')
        count('Drop Target', 2)
        count('Drop Source', 1)
        destination = show('Drop Target')
        # Show the source alongside the destination, with both contents visible.
        shelf('Drop Source', 'show')
        source = session.wait(lambda: window('Drop Source'), 'Drag source did not open')
        session.resize(source, 450, 400)
        session.place(source, 740, 50)
        session.focus(window('Drop Source'))
        source = window('Drop Source')
        session.point('move', source['x'] + 80, source['y'] + 112)
        session.point('press')
        session.point('move', source['x'] + 125, source['y'] + 112)
        session.point('move', destination['x'] + 180, destination['y'] + 112)
        screenshot('incoming-drop-position', destination)
        session.point('release')
        inserted = [('text', value) for value in (b'first', b'inserted', b'last')]
        session.wait(lambda: payloads('Drop Target') == inserted, 'Incoming drag did not insert before the second item')
        assert payloads('Drop Source') == [('text', b'inserted')]
        session.focus(window('Drop Target'))
        session.key('z', ctrl=True)
        session.wait(lambda: payloads('Drop Target') == inserted[::2], 'Undo did not remove the positioned drop')
        session.key('z', ctrl=True, shift=True)
        session.wait(lambda: payloads('Drop Target') == inserted, 'Redo did not restore the drop position')
        check('native_drop_inserts_before_target_and_undo_redo_preserve_order')

        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        result['status'] = 'passed'
    except Exception:
        result['error'] = traceback.format_exc()
        print(result['error'], flush=True)
        try:
            screenshot('failure')
        except Exception:
            pass
    finally:
        session.close()
        (report / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=PROJECT / 'target/debug/pantry')
    parser.add_argument('--driver', type=Path, default=PROJECT / 'target/debug/examples/input_driver')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--renderer', choices=('cpu', 'glow'), default='cpu')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    binary, driver = output / 'pantry', output / 'input_driver'
    pin_executable(args.binary.resolve(), binary)
    pin_executable(args.driver.resolve(), driver)
    print('Artifacts:', output, flush=True)
    result = qualify(output, binary, driver, args.renderer)
    result['binary_sha256'] = hashlib.sha256(binary.read_bytes()).hexdigest()
    result['driver_sha256'] = hashlib.sha256(driver.read_bytes()).hexdigest()
    (output / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return 0 if result['status'] == 'passed' else 1


if __name__ == '__main__':
    raise SystemExit(main())
