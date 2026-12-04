import type { PlayerCommand, PlayerEvent, PlayerSnapshot } from './bindings';

/** Plays a queue, in the browser or natively. Types are shared with the Rust player */
export interface PlayerBackend {
	send(command: PlayerCommand): void;
	/** The same object until something changes */
	getSnapshot(): PlayerSnapshot;
	subscribe(listener: () => void): () => void;
	onEvent(listener: (event: PlayerEvent) => void): () => void;
	/** Once the snapshot is the player's own, which may outlive the page */
	ready: Promise<void>;
}

export const DEFAULT_SNAPSHOT: PlayerSnapshot = {
	index: null,
	status: 'idle',
	position: 0,
	duration: null,
	buffered: 0,
	volume: 1,
	muted: false,
	loopMode: 'queue',
	shuffle: false,
	preferOriginal: false,
	source: null,
	playId: 0,
};
