import {Shake} from '../../gnome/extension/shake.js';

for (let mask = 1; mask <= 7; mask++) {
    const shake = new Shake();
    let triggers = 0;
    for (let i = 0; i < 18; i++) {
        if (shake.sample(mask, i % 2 * 60, 0, i * 40)) triggers++;
    }
    if (triggers !== 1) throw new Error('Must trigger once per chord');
    shake.sample(0, 0, 0, 900);
    for (let i = 0; i < 15; i++) {
        if (shake.sample(mask, 0, i % 2 * 60, 1000 + i * 300))
            throw new Error('Slow motion triggered a shake');
    }
}
