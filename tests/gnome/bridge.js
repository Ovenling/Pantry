// This suite runs on a fresh dbus-run-session bus, never the desktop bus.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {Bridge, BUS_NAME, OBJECT_PATH, INTERFACE} from '../../gnome/extension/bridge.js';
const loop = new GLib.MainLoop(null, false);
const connections = [];
function connect() {
    const connection = Gio.DBusConnection.new_for_address_sync(
        GLib.getenv('DBUS_SESSION_BUS_ADDRESS'),
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        null, null);
    connections.push(connection);
    return connection;
}
function call(connection, method, signature, args, output) {
    return new Promise((resolve, reject) => connection.call(BUS_NAME, OBJECT_PATH, INTERFACE,
        method, new GLib.Variant(signature, args), new GLib.VariantType(output),
        Gio.DBusCallFlags.NO_AUTO_START, 2000, null, (source, result) => {
            try { resolve(source.call_finish(result).deep_unpack()); }
            catch (error) { reject(error); }
        }));
}
function equal(actual, expected) {
    if (JSON.stringify(actual) !== JSON.stringify(expected))
        throw new Error(`expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
}
async function rejects(promise) {
    try { await promise; } catch { return; }
    throw new Error('Unauthorized or invalid request succeeded');
}
async function delay() {
    await new Promise(resolve => GLib.timeout_add(GLib.PRIORITY_DEFAULT, 10, () => {
        resolve(); return GLib.SOURCE_REMOVE;
    }));
}
async function run() {
    const server = connect();
    const owner = connect();
    const stranger = connect();
    const pid = new Gio.Credentials().get_unix_pid();
    const window = {};
    let info = {native: true, appId: 'ing.ovenl.pantry', title: 'Pantry · Main Shelf', pid};
    let locked = false;
    const configured = [];
    const released = [];
    const bridge = new Bridge(server, {
        locked: () => locked,
        find: (callerPid, title) => callerPid === pid && title === info.title ? window : null,
        describe: () => info,
        snapshot: () => ({at: [-400, 32], size: [720, 456], monitor: 0, monitors: []}),
        configure: (entry, request) => { configured.push([entry.sender, request]); return true; },
        release: entries => released.push(...entries.map(entry => entry.id)),
        failed: error => { throw error; },
    });
    await bridge.start();
    equal(await call(owner, 'Ping', '()', [], '(u)'), [1]);
    equal(await call(owner, 'Snapshot', '(s)', ['Pantry Settings'], '(s)'), ['']);
    const [payload] = await call(owner, 'Snapshot', '(s)', [info.title], '(s)');
    const snapshot = JSON.parse(payload);
    equal(snapshot.at, [-400, 32]);
    equal(snapshot.size, [720, 456]);
    equal(/^[0-9a-f-]{36}$/.test(snapshot.id), true);
    const id = snapshot.id;
    const child = Gio.Subprocess.new(['gjs', '-m', 'tests/gnome/stranger.js'], Gio.SubprocessFlags.NONE);
    await new Promise((resolve, reject) => child.wait_check_async(null, (source, result) => {
        try { source.wait_check_finish(result); resolve(); }
        catch (error) { reject(error); }
    }));
    equal(JSON.parse((await call(owner, 'Snapshot', '(s)', [info.title], '(s)'))[0]).id, id);
    await rejects(call(stranger, 'Snapshot', '(s)', [info.title], '(s)'));
    await rejects(call(stranger, 'Configure', '(sibii)', [id, 0, true, 5, 6], '(b)'));
    equal(configured, []);
    equal(await call(owner, 'Configure', '(sibii)', [id, 0, true, -200, 100], '(b)'), [true]);
    equal(configured, [[owner.get_unique_name(), {monitor: 0, at: [-200, 100]}]]);
    await rejects(call(owner, 'Configure', '(sibii)', [id, -1, true, 0, 0], '(b)'));
    equal(configured.length, 1);
    locked = true;
    equal(await call(owner, 'Snapshot', '(s)', [info.title], '(s)'), ['']);
    locked = false;
    info = {...info, appId: 'ing.ovenl.pantry.settings'};
    await rejects(call(owner, 'Configure', '(sibii)', [id, 0, false, 0, 0], '(b)'));
    equal(configured.length, 1);
    equal(released, [id]);
    info = {...info, appId: 'ing.ovenl.pantry'};
    const fresh = JSON.parse((await call(owner, 'Snapshot', '(s)', [info.title], '(s)'))[0]);
    equal(fresh.id === id, false);
    owner.close_sync(null);
    for (let i = 0; i < 100 && released.length < 2; i++) await delay();
    equal(released, [id, fresh.id]);
    const replacement = JSON.parse((await call(stranger, 'Snapshot', '(s)', [info.title], '(s)'))[0]);
    equal(replacement.id === fresh.id, false);
    bridge.stop();
    equal(released, [id, fresh.id, replacement.id]);
    await rejects(call(stranger, 'Ping', '()', [], '(u)'));
    print('GNOME bridge tests passed with private real D-Bus sender/PID authentication');
}
let failure;
run().catch(error => { failure = error; }).finally(() => loop.quit());
loop.run();
for (const connection of connections) if (!connection.is_closed()) connection.close_sync(null);
if (failure) throw failure;
