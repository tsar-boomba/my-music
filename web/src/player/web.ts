import type { PlayerCommand, PlayerEvent, PlayerSnapshot, QueueItem, QueueView, SourceKind, Sources } from './bindings';
import { DEFAULT_SNAPSHOT, EMPTY_QUEUE, PlayerBackend } from './backend';
import { Queue } from './queue';
import { ListenTracker } from './listens';

/** Heard this long, or half a shorter song, counts as a play */
const LISTEN_SECS = 30;
const MEDIA_SESSION = 'mediaSession' in navigator;
const DEFAULT_ARTWORK =
	'data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 viewBox=%220 0 100 100%22><text y=%22.9em%22 font-size=%2290%22>💣</text></svg>';

/** Like the Rust player's Sources::pick */
export const pickSource = (sources: Sources, preferOriginal: boolean): SourceKind | null => {
	const original = sources.original ? 'original' : null;
	const opus = sources.opus ? 'opus' : null;
	return preferOriginal ? (original ?? opus) : (opus ?? original);
};

/** Plays through an audio element, with the OS controls from the media session */
export class WebBackend implements PlayerBackend {
	private audio = new Audio();
	private queue = new Queue();
	private queueView: QueueView = EMPTY_QUEUE;
	/** Settings and status, the rest comes from the audio element */
	private state: PlayerSnapshot = { ...DEFAULT_SNAPSHOT };
	private snapshot: PlayerSnapshot = { ...DEFAULT_SNAPSHOT };
	private listeners = new Set<() => void>();
	private eventListeners = new Set<(event: PlayerEvent) => void>();
	private listened = { last: 0, heard: 0, sent: false };
	/** Songs in a row that couldn't play */
	private failures = 0;
	/** As set, the element's volume also has the song's leveling */
	private volume = 1;
	/** Linear, an element can't go over full volume so only lowering applies */
	private gain = 1;

	/** Without `listens` nothing's told to the server, for visitors who have no account there */
	constructor(private listens: ListenTracker | null = new ListenTracker()) {
		const audio = this.audio;
		audio.preload = 'auto';
		if ('audioSession' in navigator) {
			// Safari: this is music, not a sound effect
			(navigator.audioSession as { type: string }).type = 'playback';
		}
		const setStatus = (status: PlayerSnapshot['status']) => () => {
			this.state.status = status;
			this.emit();
		};
		audio.addEventListener('playing', () => {
			this.failures = 0;
			setStatus('playing')();
		});
		audio.addEventListener('waiting', setStatus('loading'));
		audio.addEventListener('pause', () => {
			if (!audio.ended) setStatus('paused')();
		});
		audio.addEventListener('ended', () => this.songEnded());
		audio.addEventListener('error', () => {
			this.state.status = 'paused';
			this.error(`couldn't play this song: ${audio.error?.message || 'unknown error'}`);
			// Not when the connection dropped, it can go on from there
			if (!audio.paused && audio.error?.code !== MediaError.MEDIA_ERR_NETWORK) this.skip();
			this.emit();
		});
		audio.addEventListener('timeupdate', () => {
			this.trackListening();
			this.emit();
		});
		for (const name of ['durationchange', 'progress', 'seeked', 'volumechange']) {
			audio.addEventListener(name, () => this.emit());
		}

		if (MEDIA_SESSION) {
			const handlers: [MediaSessionAction, MediaSessionActionHandler][] = [
				['play', () => this.send({ type: 'play' })],
				['pause', () => this.send({ type: 'pause' })],
				['nexttrack', () => this.send({ type: 'next' })],
				['previoustrack', () => this.send({ type: 'prev' })],
				['seekbackward', (d) => this.send({ type: 'seek', seconds: audio.currentTime - (d.seekOffset ?? 10) })],
				['seekforward', (d) => this.send({ type: 'seek', seconds: audio.currentTime + (d.seekOffset ?? 10) })],
				['seekto', (d) => this.send({ type: 'seek', seconds: d.seekTime ?? 0 })],
			];
			for (const [action, handler] of handlers) navigator.mediaSession.setActionHandler(action, handler);
		}
	}

	send(command: PlayerCommand) {
		const audio = this.audio;
		switch (command.type) {
			case 'load':
				this.queue.load(command.queue, command.index, this.state.shuffle);
				this.queueChanged();
				if (this.queue.current()) {
					this.start(command.position, command.autoplay);
				} else {
					this.stop();
				}
				break;
			case 'play':
				this.setPlaying(true);
				break;
			case 'pause':
				this.setPlaying(false);
				break;
			case 'toggle':
				this.setPlaying(audio.paused);
				break;
			case 'next':
				this.next();
				break;
			case 'prev':
				if (this.queue.prev()) {
					this.queueChanged();
					this.start(0, true);
				}
				break;
			case 'seek':
				if (this.state.trackId != null) {
					audio.currentTime = Math.max(0, command.seconds);
					this.listened.last = audio.currentTime;
				}
				break;
			case 'setVolume':
				this.volume = Math.min(Math.max(command.volume, 0), 1);
				this.applyVolume();
				break;
			case 'setLeveling':
				this.state.leveling = command.on;
				break;
			case 'setMuted':
				audio.muted = command.muted;
				break;
			case 'setLoop':
				this.state.loopMode = command.mode;
				break;
			case 'setShuffle':
				this.state.shuffle = command.shuffle;
				this.queue.setShuffle(command.shuffle);
				this.queueChanged();
				break;
			case 'setPreferOriginal':
				this.state.preferOriginal = command.prefer;
				break;
			case 'setSource':
				if (this.state.source != null && this.state.source !== command.kind) {
					this.playFrom(command.kind, audio.currentTime, !audio.paused);
				}
				break;
			case 'enqueue':
				this.queue.enqueue(command.items);
				this.queueChanged();
				break;
			case 'moveQueued': {
				const from = this.find(command.queued, command.from, command.id);
				const to = this.find(command.queued, command.to, command.toId);
				if (from != null && to != null && this.queue.move(command.queued, from, to)) this.queueChanged();
				break;
			}
			case 'removeQueued': {
				const index = this.find(command.queued, command.index, command.id);
				if (index != null && this.queue.remove(command.queued, index)) this.queueChanged();
				break;
			}
			case 'playQueued': {
				const index = this.find(command.queued, command.index, command.id);
				if (index != null && this.queue.play(command.queued, index)) {
					this.queueChanged();
					this.start(0, true);
				}
				break;
			}
			case 'clearQueued':
				this.queue.clearQueued();
				this.queueChanged();
				break;
		}
		this.emit();
	}

	ready = Promise.resolve();

	/** By its id if given, the list may have moved on since it was shown */
	private find(queued: boolean, at: number, id?: number | null) {
		return id != null ? this.queue.find(queued, id) : at;
	}

	getSnapshot = () => this.snapshot;

	getQueue = () => this.queueView;


	private queueChanged() {
		this.queueView = this.queue.view();
	}

	subscribe = (listener: () => void) => {
		this.listeners.add(listener);
		return () => void this.listeners.delete(listener);
	};

	onEvent = (listener: (event: PlayerEvent) => void) => {
		this.eventListeners.add(listener);
		return () => void this.eventListeners.delete(listener);
	};

	/** Nothing loaded, like a fresh player */
	private stop() {
		this.audio.pause();
		this.audio.removeAttribute('src');
		this.audio.load();
		this.state = { ...this.state, index: null, trackId: null, queued: false, source: null, status: 'idle' };
		if (MEDIA_SESSION) navigator.mediaSession.metadata = null;
	}

	private next() {
		if (this.queue.next(this.state.shuffle)) {
			this.queueChanged();
			this.start(0, true);
		}
	}

	/** Past a song that can't play, unless none seem to */
	private skip() {
		if (++this.failures < 5) this.next();
	}

	private setPlaying(playing: boolean) {
		if (this.state.trackId == null) {
			if (!playing) return;
			if (this.queue.current()) this.start(0, true);
			else this.next();
			return;
		}
		// It failed to load, try again
		if (playing && this.audio.error) this.playFrom(this.state.source!, this.audio.currentTime, true);
		else if (playing) this.play();
		else this.audio.pause();
	}

	private play() {
		this.state.status = 'loading';
		// Browsers refuse until the page has been interacted with. Ones that can't load are an error event too
		this.audio.play().catch((e) => {
			if (e instanceof DOMException && ['AbortError', 'NotSupportedError'].includes(e.name)) return;
			this.state.status = 'paused';
			this.emit();
		});
	}

	/** A new play of the queue's current song */
	private start(position: number, play: boolean) {
		const item = this.queue.current();
		if (!item) return;
		const kind = pickSource(item.sources, this.state.preferOriginal);
		if (!kind) {
			this.error(`${item.title} has no files to play`);
			if (play) this.skip();
			return;
		}
		this.state.index = this.queue.index();
		this.state.trackId = item.trackId;
		this.state.queued = this.queue.playingQueued();
		this.state.playId += 1;
		this.listened = { last: position, heard: 0, sent: false };
		this.playFrom(kind, position, play);

		if (MEDIA_SESSION) {
			navigator.mediaSession.metadata = new MediaMetadata({
				title: item.title,
				artist: item.artist,
				album: item.album,
				artwork: item.artwork
					? [{ src: item.artwork, sizes: '700x700' }]
					: [{ src: DEFAULT_ARTWORK, type: 'image/svg+xml' }],
			});
		}
	}

	/** Loads the current song's `kind` file at `position`, for a start or a new file */
	private playFrom(kind: SourceKind, position: number, play: boolean) {
		const url = this.queue.current()?.sources[kind];
		if (!url) return;
		const audio = this.audio;
		this.state.source = kind;
		this.gain = this.songGain();
		this.applyVolume();
		audio.src = url;
		// Replaces the last song's, which may not have loaded
		audio.onloadedmetadata = position > 0 ? () => (audio.currentTime = position) : null;
		if (play) {
			this.play();
		} else {
			this.state.status = 'paused';
		}
	}

	/** Album gain when a song next to it in play order is from its album, else its own */
	private songGain() {
		const item = this.queue.current();
		const gain = this.state.leveling ? item?.gain : undefined;
		if (!item || !gain) return 1;
		const sameAlbum = (other: QueueItem | null) =>
			!!other && other.trackId !== item.trackId && item.albumId != null && other.albumId === item.albumId;
		const album = sameAlbum(this.queue.peekNext(this.state.shuffle)) || sameAlbum(this.queue.peekPrev());
		return Math.min(10 ** ((album ? gain.album : gain.track) / 20), 1);
	}

	private applyVolume() {
		this.audio.volume = this.volume * this.gain;
	}

	private songEnded() {
		if (this.state.loopMode === 'song') {
			this.state.playId += 1;
			this.listened = { last: 0, heard: 0, sent: false };
			this.audio.currentTime = 0;
			this.play();
		} else {
			// Unless there's another
			this.state.status = 'paused';
			this.next();
		}
		this.emit();
	}

	private trackListening() {
		if (this.audio.paused || this.listened.sent) return;
		const position = this.audio.currentTime;
		const delta = position - this.listened.last;
		this.listened.last = position;
		if (delta > 0 && delta < 2) this.listened.heard += delta;
		const needed = Math.min(LISTEN_SECS, (this.audio.duration || Infinity) / 2);
		const item = this.queue.current();
		if (this.listened.heard >= needed && item) {
			this.listened.sent = true;
			this.dispatch({ type: 'listened', trackId: item.trackId });
		}
	}

	private error(message: string) {
		console.warn('player:', message);
		this.dispatch({ type: 'error', message });
	}

	private dispatch(event: PlayerEvent) {
		this.eventListeners.forEach((listener) => listener(event));
	}

	/** New snapshot for the ui and the OS controls */
	private emit() {
		const audio = this.audio;
		const duration = Number.isFinite(audio.duration) ? audio.duration : null;
		let buffered = 0;
		for (let i = 0; i < audio.buffered.length; i++) {
			if (audio.buffered.start(i) <= audio.currentTime && audio.currentTime <= audio.buffered.end(i)) {
				buffered = audio.buffered.end(i) - audio.currentTime;
			}
		}
		this.snapshot = {
			...this.state,
			position: audio.currentTime,
			duration,
			buffered,
			volume: this.volume,
			muted: audio.muted,
		};
		const item = (this.state.trackId != null && this.queue.current()) || undefined;
		this.listens?.observe(
			item && {
				trackId: item.trackId,
				playId: this.state.playId,
				position: audio.currentTime,
				active: this.state.status === 'playing' || this.state.status === 'loading',
			},
		);
		if (MEDIA_SESSION) {
			navigator.mediaSession.playbackState =
				this.state.status === 'paused' ? 'paused' : this.state.trackId != null ? 'playing' : 'none';
			if (duration != null) {
				navigator.mediaSession.setPositionState({
					duration,
					position: Math.min(audio.currentTime, duration),
					playbackRate: audio.playbackRate,
				});
			}
		}
		this.listeners.forEach((listener) => listener());
	}
}
