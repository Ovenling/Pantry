// Shell-independent security and lock lease regressions; no desktop bus access.
import * as policy from '../../gnome/extension/policy.js';

let passed = 0;
function test(name, body) {
    try { body(); passed++; print(`ok ${passed} - ${name}`); }
    catch (error) { throw new Error(`${name}: ${error.message}`); }
}
function equal(actual, expected) {
    if (JSON.stringify(actual) !== JSON.stringify(expected))
        throw new Error(`expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
}
function rejects(body) {
    let rejected = false;
    try { body(); } catch { rejected = true; }
    equal(rejected, true);
}
const owner = {sender: ':1.4', pid: 4242};
const candidate = {pid: 4242, native: true, appId: 'ing.ovenl.pantry', title: 'Pantry · Main Shelf'};
const id = '11111111-1111-4111-8111-111111111111';
function prepared() {
    let next = 0;
    const registry = new policy.Registry(() => `${String(++next).padStart(8, '0')}-1111-4111-8111-111111111111`);
    const window = {};
    const entry = registry.claim(owner, candidate.title, window, candidate);
    return {registry, window, entry};
}

test('shelf ownership authorization is available', () => {
    equal(typeof policy.Registry, 'function');
});
test('only the caller native PID, exact app ID and shelf title can acquire a capability', () => {
    const {registry, window, entry} = prepared();
    equal(entry.sender, ':1.4');
    equal(entry.pid, 4242);
    equal(entry.window, window);
    for (const changed of [{pid: 4243}, {native: false}, {appId: 'ing.ovenl.pantry.settings'},
        {appId: 'ing.ovenl.pantry.extra'}, {title: 'Pantry Settings'}, {title: 'Pantry · Main Shelf extra'}])
        equal(registry.claim(owner, candidate.title, {}, {...candidate, ...changed}), null);
    for (const title of ['Pantry · ', 'Pantry · a;exec', 'Pantry · a\nb', 'Pantry · a  b',
        `Pantry · ${'a'.repeat(49)}`, 'Pantry Settings'])
        rejects(() => registry.claim(owner, title, {}, {...candidate, title}));
});
test('issued IDs are bound to both the unique sender and its authenticated PID', () => {
    const {registry, entry, window} = prepared();
    equal(registry.resolve(owner, entry.id, candidate), entry);
    for (const stranger of [{sender: ':1.5', pid: 4242}, {sender: ':1.4', pid: 4243}]) {
        rejects(() => registry.resolve(stranger, entry.id, candidate));
        rejects(() => registry.claim(stranger, candidate.title, window, candidate));
    }
    rejects(() => registry.resolve(owner, id, candidate));
    rejects(() => registry.resolve(owner, 'not-an-issued-id', candidate));
    equal(registry.claim(owner, candidate.title, window, candidate), entry);
});
test('an acquired native window cannot retitle or change identity while retaining privileges', () => {
    const {registry, entry} = prepared();
    for (const changed of [{pid: 4243}, {native: false}, {appId: 'other'},
        {title: 'Pantry · other'}, {title: 'Pantry Settings'}])
        rejects(() => registry.resolve(owner, entry.id, {...candidate, ...changed}));
});
test('disconnect revokes only that sender and new ownership gets a fresh capability', () => {
    const {registry, window, entry} = prepared();
    const other = {sender: ':1.5', pid: 5000};
    const second = registry.claim(other, candidate.title, {}, {...candidate, pid: 5000});
    equal(registry.dropSender(':1.4'), [entry]);
    rejects(() => registry.resolve(owner, entry.id, candidate));
    equal(registry.resolve(other, second.id, {...candidate, pid: 5000}), second);
    const replacement = registry.claim(owner, candidate.title, window, candidate);
    equal(replacement.id === entry.id, false);
    equal(registry.forget(replacement.id), [replacement]);
    equal(registry.clear(), [second]);
    rejects(() => registry.resolve(other, second.id, {...candidate, pid: 5000}));
});
test('invalid principals and exhausting the per-caller limit cannot acquire capabilities', () => {
    const {registry, entry} = prepared();
    for (const principal of [{sender: 'well.known', pid: 4242}, {sender: ':1.4', pid: 0},
        {sender: ':1.4', pid: 1.5}])
        rejects(() => registry.claim(principal, candidate.title, {}, candidate));
    for (let i = 1; i < 64; i++) registry.claim(owner, candidate.title, {}, candidate);
    rejects(() => registry.claim(owner, candidate.title, {}, candidate));
    equal(registry.resolve(owner, entry.id, candidate), entry);
});
test('random ID collisions fail closed instead of rebinding an existing capability', () => {
    const registry = new policy.Registry(() => id);
    const entry = registry.claim(owner, candidate.title, {}, candidate);
    rejects(() => registry.claim(owner, candidate.title, {}, candidate));
    equal(registry.resolve(owner, id, candidate), entry);
});
test('configure validates only bounded integral logical positions and monitor indices', () => {
    equal(policy.configureRequest(0, false, 0, 0), {monitor: 0, at: null});
    equal(policy.configureRequest(2, true, -1920, 300), {monitor: 2, at: [-1920, 300]});
    for (const args of [[-1, true, 0, 0], [1000000, true, 0, 0], [1.5, true, 0, 0],
        [0, 1, 0, 0], [0, true, NaN, 0], [0, true, 1000001, 0], [0, true, 0, -1000001]])
        rejects(() => policy.configureRequest(...args));
});
test('lock updates balance one mapping inhibit and cleanup never leaves a normal shelf hidden', () => {
    const lease = new policy.MappingLease();
    equal([lease.update(false), lease.update(true), lease.update(true), lease.update(false),
        lease.update(false)], [null, 'inhibit', null, 'uninhibit', null]);
    equal([lease.update(true), lease.release(), lease.release()], ['inhibit', 'uninhibit', null]);
});
print(`${passed} GNOME policy tests passed`);
