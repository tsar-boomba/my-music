import { commands, events, PlayerCommand, PlayerEvent, PlayerSnapshot } from './bindings';
import { DEFAULT_SNAPSHOT, PlayerBackend } from './backend';

const absolute = (url: string | null | undefined) => (url ? new URL(url, location.href).href : undefined);

/** The native player, when running in the app */
export class TauriBackend implements PlayerBackend {
	private snapshot: PlayerSnapshot = DEFAULT_SNAPSHOT;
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
	}

	send(command: PlayerCommand) {
		if (command.type === 'load') {
			// The player isn't on this page, it needs whole urls
			command = {
				...command,
				queue: command.queue.map((item) => ({
					...item,
					artwork: absolute(item.artwork),
					sources: { original: absolute(item.sources.original), opus: absolute(item.sources.opus) },
				})),
			};
		}
		commands.playerSend(command).catch(console.error);
	}

	getSnapshot = () => this.snapshot;

	subscribe = (listener: () => void) => {
		this.listeners.add(listener);
		return () => void this.listeners.delete(listener);
	};

	onEvent = (listener: (event: PlayerEvent) => void) => {
		this.eventListeners.add(listener);
		return () => void this.eventListeners.delete(listener);
	};
}
