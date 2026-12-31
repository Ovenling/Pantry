// A focused, opaque ordinary window for LabWC's shelf stacking test.
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk?version=4.0';
import Gdk from 'gi://Gdk?version=4.0';
if (GLib.getenv('PANTRY_PRIVATE_COMPOSITOR_TEST') !== '1' ||
    !GLib.getenv('DBUS_SESSION_BUS_ADDRESS')?.startsWith('unix:path=/tmp/pantry-native-comp-'))
    throw new Error('An owned private compositor test is required');
Gtk.init();
const loop = new GLib.MainLoop(null, false);
const window = new Gtk.Window({title: 'Pantry stacking cover', default_width: 640,
    default_height: 400, decorated: false});
const provider = new Gtk.CssProvider();
provider.load_from_data('window { background-color: #d82070; }', -1);
Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), provider,
    Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION);
window.connect('notify::is-active', () => { if (window.is_active) print('focused'); });
window.connect('close-request', () => { loop.quit(); return false; });
window.present();
print('ready');
loop.run();
