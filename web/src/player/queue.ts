import type { QueueItem, QueueView, QueuedItem } from './bindings';

/** Loaded songs said with what they are, more than a list shows */
const SHOWN = 100;

/**
 * What plays next, like the Rust player's queue: songs the user queued first,
 * then the loaded ones in order or shuffled. Edits to the loaded order last
 * until it wraps around
 */
export class Queue {
	private items: QueueItem[] = [];
	/** The next round's order when shuffled, made ahead so it can be peeked */
	private shuffled: number[] = [];
	/** Indexes into `items` in play order, edits change this */
	private order: number[] = [];
	/** In `order`, the loaded song playing or last played */
	private position = 0;
	private user: QueuedItem[] = [];
	/** The user's song playing, if one is */
	private playing: QueuedItem | null = null;
	private nextId = 0;

	/** Replaces the loaded songs, the user's queue stays */
	load(items: QueueItem[], index: number, shuffle: boolean) {
		this.items = items;
		this.order = items.map((_, i) => i);
		this.position = Math.max(Math.min(index, items.length - 1), 0);
		this.playing = null;
		this.setShuffle(shuffle);
	}

	/** All the loaded songs in a random order, `first` first */
	private shuffle(first: number | null) {
		const order = this.items.map((_, i) => i).filter((i) => i !== first);
		for (let i = order.length - 1; i > 0; i--) {
			const j = Math.floor(Math.random() * (i + 1));
			[order[i], order[j]] = [order[j], order[i]];
		}
		return first != null ? [first, ...order] : order;
	}

	/** A new next round, not starting with the song this one ends on */
	private reshuffle() {
		this.shuffled = this.shuffle(null);
		if (this.shuffled.length > 1 && this.shuffled[0] === this.order[this.order.length - 1]) {
			const other = 1 + Math.floor(Math.random() * (this.shuffled.length - 1));
			[this.shuffled[0], this.shuffled[other]] = [this.shuffled[other], this.shuffled[0]];
		}
	}

	private original(shuffle: boolean) {
		return shuffle ? [...this.shuffled] : this.items.map((_, i) => i);
	}

	/** The loaded song playing or last played */
	index(): number | null {
		return this.order[this.position] ?? null;
	}

	current(): QueueItem | null {
		if (this.playing) return this.playing.item;
		const index = this.index();
		return index != null ? (this.items[index] ?? null) : null;
	}

	playingQueued() {
		return this.playing != null;
	}

	/** The user's next song, else the next loaded one. Past the end, the loaded songs go back to how they were */
	next(shuffle: boolean): boolean {
		const queued = this.user.shift();
		if (queued) {
			this.playing = queued;
			return true;
		}
		if (!this.order.length) return false;
		this.playing = null;
		this.position += 1;
		if (this.position >= this.order.length) {
			this.order = this.original(shuffle);
			this.position = 0;
			if (shuffle) this.reshuffle();
		}
		return true;
	}

	/** From the user's song back to the loaded one before it, else the loaded one before this */
	prev(): boolean {
		if (!this.order.length) return false;
		if (this.playing) {
			this.playing = null;
		} else {
			this.position = (this.position + this.order.length - 1) % this.order.length;
		}
		return true;
	}

	/** What `next` would play */
	peekNext(shuffle: boolean): QueueItem | null {
		if (this.user.length) return this.user[0].item;
		const index = this.order[this.position + 1] ?? this.original(shuffle)[0];
		return index != null ? (this.items[index] ?? null) : null;
	}

	/** What `prev` would play */
	peekPrev(): QueueItem | null {
		if (!this.order.length) return null;
		const position = this.playing ? this.position : (this.position + this.order.length - 1) % this.order.length;
		return this.items[this.order[position]] ?? null;
	}

	/** Back to the plain order, or a new shuffled one starting from the song playing so all the rest play after it */
	setShuffle(shuffle: boolean) {
		const index = this.index();
		if (shuffle) {
			this.order = this.shuffle(index);
			this.position = 0;
			this.reshuffle();
		} else {
			this.order = this.items.map((_, i) => i);
			this.position = index ?? 0;
		}
	}

	/** Where a song is in `view()`'s list, by its queued id or its index in the loaded songs */
	find(queued: boolean, id: number): number | null {
		const at = queued ? this.user.findIndex((q) => q.id === id) : this.order.slice(this.upcoming()).indexOf(id);
		return at >= 0 ? at : null;
	}

	enqueue(items: QueueItem[]) {
		for (const item of items) this.user.push({ id: ++this.nextId, item });
	}

	clearQueued() {
		this.user = [];
	}

	/** Where the loaded songs left start in `order` */
	private upcoming() {
		return Math.min(this.position + 1, this.order.length);
	}

	move(queued: boolean, from: number, to: number): boolean {
		const list = queued ? this.user : this.order;
		const start = queued ? 0 : this.upcoming();
		const len = list.length - start;
		if (from < 0 || to < 0 || from >= len || to >= len) return false;
		const [moved] = list.splice(start + from, 1);
		(list as unknown[]).splice(start + to, 0, moved);
		return true;
	}

	remove(queued: boolean, index: number): boolean {
		const list = queued ? this.user : this.order;
		const at = (queued ? 0 : this.upcoming()) + index;
		if (index < 0 || at >= list.length) return false;
		list.splice(at, 1);
		return true;
	}

	/** Jumps to one, the user's songs before it are skipped */
	play(queued: boolean, index: number): boolean {
		if (queued) {
			if (index < 0 || index >= this.user.length) return false;
			this.playing = this.user.splice(0, index + 1)[index];
		} else {
			const at = this.upcoming() + index;
			if (index < 0 || at >= this.order.length) return false;
			this.position = at;
			this.playing = null;
		}
		return true;
	}

	view(): QueueView {
		const next = this.order.slice(this.upcoming());
		const upcoming = next.slice(0, SHOWN).map((i) => ({ id: i, trackId: this.items[i].trackId }));
		return { queued: [...this.user], next, upcoming };
	}
}
