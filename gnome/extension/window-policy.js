import {MappingLease} from './policy.js';

// Keep a NORMAL xdg-shell role: Mutter's ordinary pointer focus supplies the
// native clipboard serial. Placement never focuses, activates or warps input.
export class WindowPolicy {
    constructor(window) {
        this._window = window;
        this._wasAbove = window.is_above();
        this._wasSticky = window.is_on_all_workspaces();
        this._lease = new MappingLease();
        this._pending = null;
        this._released = false;
    }

    configure(request, locked) {
        if (this._released) return false;
        this._pending = request;
        this.sync(locked);
        return true;
    }

    sync(locked) {
        if (this._released) return;
        this._mapping(this._lease.update(locked));
        if (locked || !this._pending) return;
        const window = this._window;
        const request = this._pending;
        this._pending = null;
        if (window.is_fullscreen()) window.unmake_fullscreen();
        if (window.is_maximized()) window.unmaximize();
        if (!window.is_on_all_workspaces()) window.stick();
        if (!window.is_above()) window.make_above();
        if (window.get_monitor() !== request.monitor) window.move_to_monitor(request.monitor);
        if (request.at) window.move_frame(false, request.at[0], request.at[1]);
    }

    _mapping(action) {
        if (action === 'inhibit') this._window.inhibit_mapped();
        else if (action === 'uninhibit') this._window.uninhibit_mapped();
    }

    release(managed = true) {
        if (this._released) return;
        this._released = true;
        this._pending = null;
        if (!managed) return;
        try {
            if (!this._wasAbove && this._window.is_above()) this._window.unmake_above();
            if (!this._wasSticky && this._window.is_on_all_workspaces()) this._window.unstick();
        } finally {
            this._mapping(this._lease.release());
        }
    }
}
