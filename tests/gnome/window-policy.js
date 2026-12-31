// Exercise the real policy against the small external Meta.Window boundary.
import {WindowPolicy} from '../../gnome/extension/window-policy.js';

function equal(actual, expected) {
    if (JSON.stringify(actual) !== JSON.stringify(expected))
        throw new Error(`expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
}
function window() {
    return {
        above: false, sticky: false, maximized: false, fullscreen: false,
        monitor: 0, at: [30, 40], inhibited: 0, focused: 0,
        is_above() { return this.above; },
        is_on_all_workspaces() { return this.sticky; },
        is_fullscreen() { return this.fullscreen; },
        is_maximized() { return this.maximized; },
        unmake_fullscreen() { this.fullscreen = false; },
        unmaximize() { this.maximized = false; },
        make_above() { this.above = true; },
        unmake_above() { this.above = false; },
        stick() { this.sticky = true; },
        unstick() { this.sticky = false; },
        get_monitor() { return this.monitor; },
        move_to_monitor(monitor) { this.monitor = monitor; },
        move_frame(_userOperation, x, y) { this.at = [x, y]; },
        inhibit_mapped() { this.inhibited++; },
        uninhibit_mapped() { this.inhibited--; },
        activate() { this.focused++; },
        focus() { this.focused++; },
    };
}

const shelf = window();
const policy = new WindowPolicy(shelf);
policy.configure({monitor: 1, at: [-1200, 80]}, false);
equal([shelf.above, shelf.sticky, shelf.monitor, shelf.at, shelf.focused],
    [true, true, 1, [-1200, 80], 0]);
policy.sync(true);
policy.sync(true);
equal(shelf.inhibited, 1);
policy.configure({monitor: 2, at: [2200, 300]}, true);
equal([shelf.monitor, shelf.at, shelf.focused], [1, [-1200, 80], 0]);
policy.sync(false);
equal([shelf.monitor, shelf.at, shelf.inhibited, shelf.focused], [2, [2200, 300], 0, 0]);
policy.release();
equal([shelf.above, shelf.sticky, shelf.inhibited], [false, false, 0]);

// Disconnecting while locked releases only our reference-counted inhibit and
// restores normal compositor ownership instead of permanently hiding the app.
const locked = window();
const lockedPolicy = new WindowPolicy(locked);
lockedPolicy.configure({monitor: 1, at: [100, 200]}, false);
lockedPolicy.sync(true);
lockedPolicy.release();
lockedPolicy.release();
equal([locked.above, locked.sticky, locked.inhibited, locked.focused], [false, false, 0, 0]);

// Existing above/sticky preferences survive enabling and disabling the helper;
// the extension does not impose a new position when none was requested.
const preexisting = window();
preexisting.above = preexisting.sticky = true;
preexisting.maximized = preexisting.fullscreen = true;
const previousPolicy = new WindowPolicy(preexisting);
previousPolicy.configure({monitor: 0, at: null}, false);
equal([preexisting.at, preexisting.maximized, preexisting.fullscreen], [[30, 40], false, false]);
previousPolicy.release();
equal([preexisting.above, preexisting.sticky, preexisting.focused], [true, true, 0]);
print('GNOME window policy tests passed: deferred lock placement, cleanup, and no automatic focus');
