// Three brisk reversals, then require a modifier change before retriggering.
export class Shake {
    sample(mask, x, y, now) {
        if (!mask || mask !== this.mask) {
            Object.assign(this, {mask, x, y, dx: 0, dy: 0, last: -Infinity, turns: 0});
            return false;
        }
        if (this.turns >= 3) return false;
        const dx = x - this.x;
        const dy = y - this.y;
        if (dx * dx + dy * dy < 36 * 36) return false;
        if (now - this.last > 220) this.turns = 0;
        else if (dx * this.dx + dy * this.dy < 0) this.turns++;
        Object.assign(this, {dx, dy, x, y, last: now});
        return this.turns >= 3;
    }
}
