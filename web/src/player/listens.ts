import { apiUrl } from '../api';
import type { NewListen } from '../types/NewListen';

/** Resent this often while playing, so a closed tab loses little */
const SEND_EVERY_SECS = 15;
/** Most held while the server can't be reached */
const MAX_PENDING = 500;
const STORAGE_KEY = 'player.pendingListens';

export type Observed = {
	trackId: number;
	/** Changes every time a song starts, even the same one again */
	playId: number;
	position: number;
	/** Playing or loading, a stall doesn't end a span */
	active: boolean;
};

type Span = { trackId: number; playId: number; startedAt: number; position: number; heard: number; last: number; sent: number };

const key = (l: NewListen) => `${l.startedAt}:${l.trackId}`;

/**
 * Spans of a song heard straight through, ended by a pause, seek or song change.
 * Same rules as the native player's listens.rs
 */
export class ListenTracker {
	private span: Span | null = null;
	private pending = new Map<string, NewListen>();
	private sending = false;

	constructor() {
		try {
			const saved: NewListen[] = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? '[]');
			for (const l of saved) this.pending.set(key(l), l);
		} catch {
			// Nothing worth keeping
		}
		addEventListener('pagehide', () => this.end(true));
	}

	/** Call on every change, with nothing when nothing's loaded */
	observe(now: Observed | undefined) {
		const span = this.span;
		if (span) {
			const delta = now ? now.position - span.last : 0;
			if (now?.active && now.playId === span.playId && delta >= 0 && delta < 2) {
				span.heard += delta;
				span.last = now.position;
				if (span.heard - span.sent >= SEND_EVERY_SECS) {
					this.hold(span);
					this.flush();
				}
				return;
			}
			this.end();
		}
		if (now?.active) {
			this.span = {
				trackId: now.trackId,
				playId: now.playId,
				startedAt: Math.floor(Date.now() / 1000),
				position: Math.floor(now.position),
				heard: 0,
				last: now.position,
				sent: 0,
			};
		}
	}

	/** Leaving sends even mid-send, and outlives the page */
	private end(leaving = false) {
		if (this.span) this.hold(this.span);
		this.span = null;
		this.flush(leaving);
	}

	private hold(span: Span) {
		const heard = Math.floor(span.heard);
		span.sent = span.heard;
		if (heard < 1) return;
		const listen = { trackId: span.trackId, startedAt: span.startedAt, position: span.position, heard };
		this.pending.set(key(listen), listen);
		// Oldest go first
		for (const old of this.pending.keys()) {
			if (this.pending.size <= MAX_PENDING) break;
			this.pending.delete(old);
		}
		this.save();
	}

	private save() {
		try {
			localStorage.setItem(STORAGE_KEY, JSON.stringify([...this.pending.values()]));
		} catch {
			// Full or blocked, they're still held in memory
		}
	}

	/** Failures stay pending for the next one */
	private async flush(leaving = false) {
		if ((this.sending && !leaving) || !this.pending.size) return;
		const batch = [...this.pending.values()];
		this.sending = true;
		try {
			const res = await fetch(apiUrl('/listens'), {
				method: 'POST',
				credentials: 'include',
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify(batch),
				keepalive: leaving,
			});
			if (!res.ok) throw new Error(`Bad response ${res.status}`);
			// Unless it grew while sending
			for (const sent of batch) {
				if (this.pending.get(key(sent))?.heard === sent.heard) this.pending.delete(key(sent));
			}
			this.save();
		} catch (e) {
			console.warn('listens:', e);
		} finally {
			this.sending = false;
		}
	}
}
