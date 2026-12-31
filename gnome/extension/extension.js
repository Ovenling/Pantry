/* SPDX-License-Identifier: MIT
 * MIT License
 *
 * Copyright (c) 2026 Yan Li
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Clutter from 'gi://Clutter';
import {Shake} from './shake.js';
import Meta from 'gi://Meta';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Bridge} from './bridge.js';
import {PolicyError} from './policy.js';
import {WindowPolicy} from './window-policy.js';

export default class PantryExtension extends Extension {
    enable() {
        this._states = new Map();
        this._bridge = new Bridge(Gio.DBus.session, {
            locked: () => this._locked(),
            find: (pid, title) => global.display.list_all_windows().find(window => {
                const info = this._describe(window);
                return info.native && info.pid === pid && info.appId === 'ing.ovenl.pantry' && info.title === title &&
                    !!window.get_compositor_private()?.is_mapped();
            }) ?? null,
            describe: window => this._describe(window),
            snapshot: entry => this._snapshot(entry),
            configure: (entry, request) => {
                if (request.monitor >= global.display.get_n_monitors())
                    throw new PolicyError('Requested monitor is no longer available');
                return this._track(entry).policy.configure(request, this._locked());
            },
            release: entries => this._release(entries),
            failed: error => {
                console.error(`Pantry GNOME integration stopped: ${error.message}`);
                this.disable();
            },
        });
        // Only sample while the daemon has at least one configured gesture.
        // No pointer coordinates or keystrokes leave the compositor.
        this._watch = Gio.bus_watch_name(Gio.BusType.SESSION, 'ing.ovenl.pantry.Shake',
            Gio.BusNameWatcherFlags.NONE, (_bus, _name, owner) => {
                this._stopShake();
                const shake = new Shake();
                this._motion = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 25, () => {
                    const [x, y, mods] = global.get_pointer();
                    const mask = this._locked() ? 0 :
                        ((mods & Clutter.ModifierType.CONTROL_MASK ? 1 : 0) |
                         (mods & (Clutter.ModifierType.ALT_MASK ?? Clutter.ModifierType.MOD1_MASK) ? 2 : 0) |
                         (mods & Clutter.ModifierType.SHIFT_MASK ? 4 : 0));
                    if (shake.sample(mask, x, y, GLib.get_monotonic_time() / 1000))
                        this._bridge?.shake(owner, mask);
                    return GLib.SOURCE_CONTINUE;
                });
            }, () => this._stopShake());
        this._sessionModeId = Main.sessionMode.connect('updated', () => this._guard(() => this._syncLock()));
        this._screenLockId = Main.screenShield?.connect('locked-changed', () => this._guard(() => this._syncLock())) ?? 0;
        this._bridge.start().catch(error => {
            console.error(`Pantry GNOME integration could not start: ${error.message}`);
            this.disable();
        });
    }

    _stopShake() {
        if (this._motion) GLib.Source.remove(this._motion);
        this._motion = 0;
    }

    disable() {
        if (this._watch) Gio.bus_unwatch_name(this._watch);
        this._watch = 0;
        this._stopShake();
        if (this._sessionModeId) Main.sessionMode.disconnect(this._sessionModeId);
        if (this._screenLockId) Main.screenShield.disconnect(this._screenLockId);
        this._sessionModeId = this._screenLockId = 0;
        try { this._bridge?.stop(); }
        catch (error) { console.error(`Pantry GNOME cleanup failed: ${error.message}`); }
        this._bridge = null;
    }

    _guard(body) {
        try { body(); }
        catch (error) {
            console.error(`Pantry GNOME window policy failed: ${error.message}`);
            this.disable();
        }
    }

    _locked() { return Main.sessionMode.isLocked || !!Main.screenShield?.locked; }

    _describe(window) {
        return {
            native: window.get_client_type() === Meta.WindowClientType.WAYLAND && !window.get_transient_for(),
            pid: window.get_pid(), appId: window.get_wm_class(), title: window.get_title(),
        };
    }

    _track(entry) {
        let state = this._states.get(entry.id);
        if (state) return state;
        const window = entry.window;
        state = {window, policy: new WindowPolicy(window), signals: [], managed: true};
        this._states.set(entry.id, state);
        for (const signal of ['notify::title', 'notify::wm-class']) {
            state.signals.push(window.connect(signal, () => this._guard(() => {
                try { this._bridge.registry.resolve(entry, entry.id, this._describe(window)); }
                catch { this._bridge.forget(entry.id); }
            })));
        }
        state.signals.push(window.connect('unmanaged', () => this._guard(() => {
            state.managed = false;
            this._bridge.forget(entry.id);
        })));
        state.policy.sync(this._locked());
        return state;
    }

    _snapshot(entry) {
        this._track(entry);
        const window = entry.window;
        const frame = window.get_frame_rect();
        const manager = global.backend.get_monitor_manager();
        const connectors = new Map();
        for (const monitor of manager.get_monitors()) {
            const connector = monitor.get_connector();
            const index = manager.get_monitor_for_connector(connector);
            const names = connectors.get(index) ?? [];
            names.push(connector);
            connectors.set(index, names);
        }
        const monitors = [];
        const current = global.display.get_current_monitor();
        for (let id = 0; id < global.display.get_n_monitors(); id++) {
            const bounds = global.display.get_monitor_geometry(id);
            const work = window.get_work_area_for_monitor(id);
            monitors.push({
                id, name: (connectors.get(id) ?? [`monitor-${id}`]).sort().join('+'),
                x: bounds.x, y: bounds.y, width: bounds.width, height: bounds.height,
                // Mutter returns already scaled, transformed logical geometry.
                scale: 1, transform: 0,
                reserved: [Math.max(0, work.x - bounds.x), Math.max(0, work.y - bounds.y),
                    Math.max(0, bounds.x + bounds.width - work.x - work.width),
                    Math.max(0, bounds.y + bounds.height - work.y - work.height)],
                focused: id === current, disabled: false, mirrorOf: 'none',
            });
        }
        return {at: [frame.x, frame.y], size: [frame.width, frame.height], monitor: window.get_monitor(), monitors};
    }

    _syncLock() {
        const locked = this._locked();
        for (const state of this._states.values()) state.policy.sync(locked);
    }

    _release(entries) {
        let failure;
        for (const entry of entries) {
            const state = this._states.get(entry.id);
            if (!state) continue;
            this._states.delete(entry.id);
            for (const signal of state.signals) state.window.disconnect(signal);
            try { state.policy.release(state.managed); }
            catch (error) { failure = error; }
        }
        if (failure) throw failure;
    }
}
