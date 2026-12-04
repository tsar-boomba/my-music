import { commands, events, PlayerCommand, PlayerEvent, PlayerSnapshot, QueueItem, QueueView } from './bindings';
import { DEFAULT_SNAPSHOT, EMPTY_QUEUE, PlayerBackend } from './backend';
import { NATIVE_API } from '../inApp';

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
	private queueing = false;
	private listeners = new Set<() => void>();
	private eventListeners = new Set<(event: PlayerEvent) => void>();
	ready: Promise<void>;

	constructor() {
		const set = (snapshot: PlayerSnapshot) => {
			this.snapshot = snapshot;
			this.listeners.forEach((listener) => listener());
		};
		events.playerUpdate.listen((e) => set(e.payload));
		events.playerNotice.listen((e) => {
			if (e.payload.type === 'error') console.warn('player:', e.payload.message);
			this.eventListeners.forEach((listener) => listener(e.payload));
		});
		this.ready = commands.playerSnapshot().then(set, console.error);
		const setQueue = (queue: QueueView) => {
			this.queue = queue;
			this.listeners.forEach((listener) => listener());
		};
		NATIVE_API.then((api) => {
			if (api < 6) return;
			this.queueing = true;
			events.queueUpdate.listen((e) => setQueue(e.payload));
			commands.playerQueueView().then(setQueue, console.error);
		});
	}

	send(command: PlayerCommand) {
		if (command.type === 'load') command = { ...command, queue: command.queue.map(withAbsoluteUrls) };
		if (command.type === 'enqueue') command = { ...command, items: command.items.map(withAbsoluteUrls) };
		commands.playerSend(command).catch(console.error);
	}

	getSnapshot = () => this.snapshot;

	getQueue = () => this.queue;

	canQueue = () => this.queueing;

	subscribe = (listener: () => void) => {
		this.listeners.add(listener);
		return () => void this.listeners.delete(listener);
	};

	onEvent = (listener: (event: PlayerEvent) => void) => {
		this.eventListeners.add(listener);
		return () => void this.eventListeners.delete(listener);
	};
}
