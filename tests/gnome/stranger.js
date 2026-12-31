// Child of the private bridge test. Its real Unix PID differs from the owner.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {BUS_NAME, OBJECT_PATH, INTERFACE} from '../../gnome/extension/bridge.js';

const reply = Gio.DBus.session.call_sync(BUS_NAME, OBJECT_PATH, INTERFACE, 'Snapshot',
    new GLib.Variant('(s)', ['Pantry · Main Shelf']), new GLib.VariantType('(s)'),
    Gio.DBusCallFlags.NO_AUTO_START, 2000, null).deep_unpack();
if (reply[0] !== '') throw new Error('A foreign Unix PID acquired the owner shelf');
