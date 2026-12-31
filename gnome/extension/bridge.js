import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {PolicyError, Registry, configureRequest} from './policy.js';

export const BUS_NAME = 'ing.ovenl.pantry.gnome';
export const INTERFACE = BUS_NAME;
export const OBJECT_PATH = '/ing/ovenl/pantry/gnome';

const XML = `<node><interface name="${INTERFACE}">
  <method name="SupportsShake"/>
  <signal name="MouseShake"><arg type="y"/></signal>
  <method name="Ping"><arg type="u" direction="out"/></method>
  <method name="Snapshot"><arg type="s" direction="in"/><arg type="s" direction="out"/></method>
  <method name="Configure">
    <arg type="s" direction="in"/><arg type="i" direction="in"/>
    <arg type="b" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/>
    <arg type="b" direction="out"/>
  </method>
</interface></node>`;

// Only *Async entry points retain Gio's actual sender. Neither PID nor native
// window handles are accepted from the client. Authentication is bounded and
// outstanding calls are invalidated when either endpoint disappears.
export class Bridge {
    constructor(connection, callbacks) {
        this.registry = new Registry(() => GLib.uuid_string_random());
        this._connection = connection;
        this._callbacks = callbacks;
        this._pending = new Set();
        this._running = false;
        this._ownerId = this._signalId = this._closedId = 0;
    }

    start() {
        this._running = true;
        this._cancellable = new Gio.Cancellable();
        this._object = Gio.DBusExportedObject.wrapJSObject(XML, this);
        this._object.export(this._connection, OBJECT_PATH);
        this._signalId = this._connection.signal_subscribe('org.freedesktop.DBus',
            'org.freedesktop.DBus', 'NameOwnerChanged', '/org/freedesktop/DBus',
            null, Gio.DBusSignalFlags.NONE, (_connection, _sender, _path, _interface, _signal, parameters) => {
                const [name, oldOwner, newOwner] = parameters.deep_unpack();
                if (!name.startsWith(':') || !oldOwner || newOwner) return;
                for (const request of this._pending) if (request.sender === name) request.alive = false;
                this._release(this.registry.dropSender(name));
            });
        this._closedId = this._connection.connect('closed', () => this._fail(new Error('Session bus closed')));
        return new Promise((resolve, reject) => {
            this._ownerId = Gio.bus_own_name_on_connection(this._connection, BUS_NAME,
                Gio.BusNameOwnerFlags.NONE, () => resolve(), () => {
                    const error = new Error('Could not own the Pantry GNOME bridge name');
                    reject(error);
                    this._fail(error);
                });
        });
    }

    _release(entries) {
        try { this._callbacks.release(entries); }
        catch (error) { this._fail(error); }
    }

    forget(id) { this._release(this.registry.forget(id)); }

    _fail(error) {
        if (!this._running) return;
        this.stop();
        this._callbacks.failed(error);
    }

    stop() {
        if (!this._running) return;
        this._running = false;
        this._cancellable.cancel();
        for (const request of this._pending) request.alive = false;
        const entries = this.registry.clear();
        try { this._callbacks.release(entries); }
        finally {
            if (this._signalId) this._connection.signal_unsubscribe(this._signalId);
            if (this._closedId) this._connection.disconnect(this._closedId);
            if (this._ownerId) Gio.bus_unown_name(this._ownerId);
            this._object?.unexport();
            this._object = null;
            this._ownerId = this._signalId = this._closedId = 0;
        }
    }

    _pid(sender) {
        return new Promise((resolve, reject) => this._connection.call(
            'org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
            'GetConnectionUnixProcessID', new GLib.Variant('(s)', [sender]),
            new GLib.VariantType('(u)'), Gio.DBusCallFlags.NO_AUTO_START, 350,
            this._cancellable, (connection, result) => {
                try { resolve(connection.call_finish(result).deep_unpack()[0]); }
                catch (error) { reject(new PolicyError(`Caller authentication failed: ${error.message}`)); }
            }));
    }

    async _invoke(invocation, resultType, body) {
        const request = {sender: invocation.get_sender(), alive: true};
        try {
            if (!this._running || this._pending.size >= 64) throw new PolicyError('Bridge unavailable or busy');
            this._pending.add(request);
            const pid = await this._pid(request.sender);
            if (!this._running || !request.alive) throw new PolicyError('Caller or bridge disappeared');
            const result = body({sender: request.sender, pid});
            invocation.return_value(new GLib.Variant(resultType, result));
        } catch (error) {
            invocation.return_dbus_error(`${INTERFACE}.Error`, error.message);
            if (!(error instanceof PolicyError)) this._fail(error);
        } finally {
            this._pending.delete(request);
        }
    }

    SupportsShakeAsync(_parameters, invocation) {
        this._invoke(invocation, '()', () => []);
    }

    shake(owner, mask) {
        if (this._running && !this._callbacks.locked())
            this._connection.emit_signal(owner, OBJECT_PATH, INTERFACE, 'MouseShake', new GLib.Variant('(y)', [mask]));
    }

    PingAsync(_parameters, invocation) { this._invoke(invocation, '(u)', () => [1]); }

    SnapshotAsync([title], invocation) {
        this._invoke(invocation, '(s)', principal => {
            // A locked session is temporary absence, not a permanent backend
            // failure. It must neither capture nor overwrite saved placement.
            if (this._callbacks.locked()) return [''];
            const window = this._callbacks.find(principal.pid, title);
            if (!window) return [''];
            const entry = this.registry.claim(principal, title, window, this._callbacks.describe(window));
            if (!entry) return [''];
            return [JSON.stringify({...this._callbacks.snapshot(entry), id: entry.id})];
        });
    }

    ConfigureAsync([id, monitor, positioned, x, y], invocation) {
        this._invoke(invocation, '(b)', principal => {
            const request = configureRequest(monitor, positioned, x, y);
            // Authenticate the capability before looking up its actual window.
            const entry = this.registry.get(principal, id);
            try { this.registry.resolve(principal, id, this._callbacks.describe(entry.window)); }
            catch (error) { this.forget(id); throw error; }
            return [this._callbacks.configure(entry, request)];
        });
    }
}
