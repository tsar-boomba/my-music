import { commands, events, PlayerCommand, PlayerEvent, PlayerSnapshot, QueueItem, QueueView } from './bindings';
import { DEFAULT_SNAPSHOT, EMPTY_QUEUE, PlayerBackend } from './backend';

const absolute = (url: string | null | undefined) => (url ? new URL(url, location.href).href : undefined);

/** The player isn't on this page, it needs whole urls */
const withAbsoluteUrls = (item: QueueItem): QueueItem => ({
	...item,
	artwork: absolute(item.artwork),
	sources: { original: absolute(item.sources.original), opus: absolute(item.sources.opus) },
});

/** The native player, when running in the app */
export class TauriBackend implements PlayerBackend {
	private snapshot: PlayerSnapshot = DEFAULT_SNAPSHOT;
	private queue: QueueView = EMPTY_QUEUE;

	private listeners = new Set<() => void>();
	private eventListeners = new Set<(event: PlayerEvent) => void>();
	ready: Promise<void>;

	constructor() {
		// Events are newer than what was asked for before they came
		let updates = 0;
		let queueUpdates = 0;
		const set = (snapshot: PlayerSnapshot) => {
			this.snapshot = snapshot;
			this.listeners.forEach((listener) => listener());
		};
		const setQueue = (queue: QueueView) => {
			this.queue = queue;
			this.listeners.forEach((listener) => listener());
		};
		// Listening first, so no change falls between asking and listening
		const listening = Promise.all([
			events.playerUpdate.listen((e) => {
				updates++;
				set(e.payload);
			}),
			events.queueUpdate.listen((e) => {
				queueUpdates++;
				setQueue(e.payload);
			}),
			events.playerNotice.listen((e) => {
				if (e.payload.type === 'error') console.warn('player:', e.payload.message);
				this.eventListeners.forEach((listener) => listener(e.payload));
			}),
		]).catch(console.error);
		const refresh = () => {
			const [seen, queueSeen] = [updates, queueUpdates];
			commands.playerQueueView().then((queue) => {
				if (queueUpdates === queueSeen) setQueue(queue);
			}, console.error);
			return commands.playerSnapshot().then((snapshot) => {
				if (updates === seen) set(snapshot);
			}, console.error);
		};
		this.ready = listening.then(refresh);

		// Updates pause while the page is hidden, like with the screen off. Older
		// apps don't know to. Once it shows, asked for, as some sent while it
		// slept can be lost
		const visible = () => {
			commands.pageVisible(!document.hidden).catch(() => {});
			if (!document.hidden) listening.then(refresh);
		};
		document.addEventListener('visibilitychange', visible);
		window.addEventListener('pageshow', visible);
		commands.pageVisible(!document.hidden).catch(() => {});
		// Positions come once a second, bars animate over that
		document.documentElement.style.setProperty('--position-ms', '1000ms');

		// A press is likely followed by something from the server, a connection
		// is opened while the finger's still down. Older apps don't know to
		let warmed = 0;
		document.addEventListener(
			'pointerdown',
			() => {
				if (Date.now() - warmed < 5000) return;
				warmed = Date.now();
				commands.playerSend({ type: 'warm' }).catch(() => {});
			},
			{ capture: true, passive: true },
		);
	}

	prepare(item: QueueItem) {
		commands.playerSend({ type: 'prepare', item: withAbsoluteUrls(item) }).catch(() => {});
	}

	/** Each call is its own task in the app, so one waits for the last to keep them in order */
	private sending: Promise<unknown> = Promise.resolve();

	send(command: PlayerCommand) {
		if (command.type === 'load') command = { ...command, queue: command.queue.map(withAbsoluteUrls) };
		if (command.type === 'enqueue') command = { ...command, items: command.items.map(withAbsoluteUrls) };
		const sent = this.sending.then(() => commands.playerSend(command));
		this.sending = sent.catch(console.error);
	}

	getSnapshot = () => this.snapshot;

	getQueue = () => this.queue;


	subscribe = (listener: () => void) => {
		this.listeners.add(listener);
		return () => void this.listeners.delete(listener);
	};

	onEvent = (listener: (event: PlayerEvent) => void) => {
		this.eventListeners.add(listener);
		return () => void this.eventListeners.delete(listener);
	};
}
