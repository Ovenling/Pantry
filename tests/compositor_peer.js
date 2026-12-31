// Independent GTK native Wayland drag endpoint, only for owned test sessions.
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk?version=4.0';
import Gdk from 'gi://Gdk?version=4.0';
import System from 'system';

if (GLib.getenv('PANTRY_PRIVATE_COMPOSITOR_TEST') !== '1' ||
    !GLib.getenv('DBUS_SESSION_BUS_ADDRESS')?.startsWith('unix:path=/tmp/pantry-native-comp-'))
    throw new Error('An owned private compositor test is required');

const [mode, path, requestedMime = 'image/png'] = ARGV;
if (!['source', 'target', 'idle', 'clipboard', 'publish'].includes(mode)) throw new Error('Unknown peer mode');
Gtk.init();
const loop = new GLib.MainLoop(null, false);
const window = new Gtk.Window({title: 'Pantry native test peer', default_width: 440,
    default_height: 180, decorated: false});
const label = new Gtk.Label({label: `Native Wayland ${mode}`});
window.set_child(label);
window.connect('close-request', () => { loop.quit(); return false; });
function receive(offered, mime, finished) {
    offered.read_async([mime], GLib.PRIORITY_DEFAULT, null, (owner, result) => {
        try {
            const [stream, actualMime] = owner.read_finish(result);
            if (actualMime !== mime) throw new Error(`Unexpected MIME: ${actualMime}`);
            const output = Gio.File.new_for_path(path).replace(null, false, Gio.FileCreateFlags.PRIVATE, null);
            output.splice_async(stream, Gio.OutputStreamSpliceFlags.CLOSE_SOURCE |
                Gio.OutputStreamSpliceFlags.CLOSE_TARGET, GLib.PRIORITY_DEFAULT, null,
                (targetStream, completed) => {
                    try {
                        targetStream.splice_finish(completed);
                        finished();
                        print('received');
                    } catch (error) { logError(error); System.exit(1); }
                });
        } catch (error) { logError(error); System.exit(1); }
    });
}
if (mode === 'source') {
    const [, bytes] = GLib.file_get_contents(path);
    const motion = new Gtk.EventControllerMotion();
    motion.connect('enter', () => { print('pointer'); });
    motion.connect('motion', () => { print('pointer'); });
    label.add_controller(motion);
    const source = new Gtk.DragSource({actions: Gdk.DragAction.COPY});
    source.set_content(Gdk.ContentProvider.new_for_bytes(requestedMime, GLib.Bytes.new(bytes)));
    source.connect('drag-begin', () => { print('drag-begin'); });
    source.connect('drag-end', () => { print('finished'); });
    label.add_controller(source);
} else if (mode === 'target') {
    const target = new Gtk.DropTargetAsync({formats: Gdk.ContentFormats.new([requestedMime]),
        actions: Gdk.DragAction.COPY});
    target.connect('drag-enter', () => Gdk.DragAction.COPY);
    target.connect('drag-motion', () => Gdk.DragAction.COPY);
    target.connect('drop', (_target, drop) => {
        receive(drop, requestedMime, () => drop.finish(Gdk.DragAction.COPY));
        return true;
    });
    label.add_controller(target);
} else if (mode === 'publish') {
    const [, encoded] = GLib.file_get_contents(path);
    const files = JSON.parse(new TextDecoder().decode(encoded));
    const providers = Object.entries(files).map(([mime, file]) => {
        const [, bytes] = GLib.file_get_contents(file);
        return Gdk.ContentProvider.new_for_bytes(mime, GLib.Bytes.new(bytes));
    });
    const keyboard = new Gtk.EventControllerKey();
    keyboard.connect('key-pressed', () => {
        window.get_display().get_clipboard().set_content(Gdk.ContentProvider.new_union(providers));
        print('published');
        return false;
    });
    window.add_controller(keyboard);
} else if (mode === 'clipboard') {
    let reading = false;
    window.connect('notify::is-active', () => {
        if (window.is_active && !reading) {
            reading = true;
            receive(window.get_display().get_clipboard(), requestedMime, () => {});
        }
    });
}
GLib.timeout_add(GLib.PRIORITY_DEFAULT, 90000, () => {
    printerr('Private native peer timeout'); System.exit(1);
});
window.present();
print('ready');
loop.run();
