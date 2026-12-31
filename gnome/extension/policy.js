// Pure authorization policy. Actual window credentials always come from Mutter.
const APP_ID = 'ing.ovenl.pantry';
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const SHELF_NAME = /^[A-Za-z0-9_-]+( [A-Za-z0-9_-]+)*$/;

export class PolicyError extends Error {}

function requirePrincipal(principal) {
    if (!principal.sender?.startsWith(':') || !Number.isInteger(principal.pid) || principal.pid <= 0)
        throw new PolicyError('An authenticated unique bus sender and PID are required');
}

function requireTitle(title) {
    const name = typeof title === 'string' && title.startsWith('Pantry · ') ? title.slice(9) : '';
    if (!name || name.length > 48 || !SHELF_NAME.test(name))
        throw new PolicyError('Expected an exact Pantry shelf title');
}

function sameWindow(entry, info) {
    return !!info && info.native === true && info.pid === entry.pid &&
        info.appId === APP_ID && info.title === entry.title;
}

export class Registry {
    constructor(issueId) {
        this._issueId = issueId;
        this._entries = new Map();
        this._windows = new WeakMap();
    }

    claim(principal, title, window, info) {
        requirePrincipal(principal);
        requireTitle(title);
        const existing = this._windows.get(window);
        if (existing) {
            const entry = this.resolve(principal, existing.id, info);
            if (entry.title !== title) throw new PolicyError('Window identity changed');
            return entry;
        }
        if (!sameWindow({...principal, title}, info)) return null;
        if (this._entries.size >= 256 ||
            [...this._entries.values()].filter(entry => entry.sender === principal.sender).length >= 64)
            throw new PolicyError('Shelf registration limit reached');
        let id;
        for (let attempt = 0; attempt < 8; attempt++) {
            const issued = this._issueId();
            if (typeof issued !== 'string' || !UUID.test(issued))
                throw new PolicyError('Could not issue a shelf capability');
            if (!this._entries.has(issued)) { id = issued; break; }
        }
        if (!id) throw new PolicyError('Could not issue a unique shelf capability');
        const entry = {...principal, id, title, window};
        this._entries.set(id, entry);
        this._windows.set(window, entry);
        return entry;
    }

    get(principal, id) {
        requirePrincipal(principal);
        if (typeof id !== 'string' || !UUID.test(id)) throw new PolicyError('Invalid shelf capability');
        const entry = this._entries.get(id);
        if (!entry || entry.sender !== principal.sender || entry.pid !== principal.pid)
            throw new PolicyError('Shelf capability does not belong to this caller');
        return entry;
    }

    resolve(principal, id, info) {
        const entry = this.get(principal, id);
        if (!sameWindow(entry, info)) throw new PolicyError('Native shelf identity changed');
        return entry;
    }

    forget(id) {
        const entry = this._entries.get(id);
        if (!entry) return [];
        this._entries.delete(id);
        this._windows.delete(entry.window);
        return [entry];
    }

    dropSender(sender) {
        return [...this._entries.values()].filter(entry => entry.sender === sender)
            .flatMap(entry => this.forget(entry.id));
    }

    clear() {
        return [...this._entries.keys()].flatMap(id => this.forget(id));
    }
}

export function configureRequest(monitor, positioned, x, y) {
    if (!Number.isInteger(monitor) || monitor < 0 || monitor >= 1000000 || typeof positioned !== 'boolean' ||
        ![x, y].every(value => Number.isInteger(value) && Math.abs(value) <= 1000000))
        throw new PolicyError('Expected a valid monitor and bounded logical coordinates');
    return {monitor, at: positioned ? [x, y] : null};
}

// Mutter mapping inhibition is reference-counted. Normal xdg-shell shelves must
// regain normal compositor ownership when the extension disconnects or stops.
export class MappingLease {
    constructor() { this._inhibited = false; }

    update(locked) {
        if (this._inhibited === locked) return null;
        this._inhibited = locked;
        return locked ? 'inhibit' : 'uninhibit';
    }

    release() { return this.update(false); }
}
