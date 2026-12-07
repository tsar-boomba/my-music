import type { PlayerCommand, PlayerEvent, PlayerSnapshot, QueueItem, QueueView } from './bindings';

/** Plays a queue, in the browser or natively. Types are shared with the Rust player */
export interface PlayerBackend {
	send(command: PlayerCommand): void;
	/** The same object until something changes */
	getSnapshot(): PlayerSnapshot;
	/** What plays next, the same object until it changes */
	getQueue(): QueueView;
	subscribe(listener: () => void): () => void;
	onEvent(listener: (event: PlayerEvent) => void): () => void;
	/** Once the snapshot is the player's own, which may outlive the page */
	ready: Promise<void>;
	/** Starts getting a song that's likely to play soon, where that helps */
	prepare?(item: QueueItem): void;
}

export const DEFAULT_SNAPSHOT: PlayerSnapshot = {
	index: null,
	trackId: null,
	queued: false,
	status: 'idle',
	position: 0,
	duration: null,
	buffered: 0,
	volume: 1,
	muted: false,
	loopMode: 'queue',
	shuffle: false,
	preferOriginal: false,
	leveling: true,
	source: null,
	playId: 0,
};

export const EMPTY_QUEUE: QueueView = { queued: [], next: [] };
