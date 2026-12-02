import type { QueueItem } from './bindings';

/** Which song comes next, like the Rust player's queue. Both orders wrap around */
export class Queue {
	readonly items: QueueItem[];
	/** Made once per queue, so toggling shuffle keeps its order */
	private shuffled: number[];

	constructor(items: QueueItem[]) {
		this.items = items;
		this.shuffled = items.map((_, i) => i);
		for (let i = this.shuffled.length - 1; i > 0; i--) {
			const j = Math.floor(Math.random() * (i + 1));
			[this.shuffled[i], this.shuffled[j]] = [this.shuffled[j], this.shuffled[i]];
		}
	}

	/** `by` steps from `index` in the chosen order */
	step(index: number, shuffle: boolean, by: number): number | null {
		const len = this.items.length;
		if (!len) return null;
		const position = shuffle ? Math.max(this.shuffled.indexOf(index), 0) : index < len ? index : 0;
		const next = (((position + by) % len) + len) % len;
		return shuffle ? this.shuffled[next] : next;
	}
}
