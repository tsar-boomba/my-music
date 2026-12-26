import { useSyncExternalStore } from 'react';
import { mutate } from 'swr';
import { IN_APP, NATIVE_API } from '../inApp';

// Whether the server can be reached: the device has a network, and the app
// says the server answers. Either can change without the other saying so, so
// each is kept and online is both
let network = navigator.onLine;
// Outside the app, and in apps too old to say, only the network goes by
let reachable = true;
let online = network && reachable;
const listeners = new Set<() => void>();

const update = () => {
	const next = network && reachable;
	if (next === online) return;
	online = next;
	listeners.forEach((listener) => listener());
	// Back, what's shown is asked for again
	if (next) mutate(() => true);
};

// Older apps only know what they check themselves
const NETWORK_TOLD = IN_APP ? NATIVE_API.then((api) => api >= 4) : Promise.resolve(false);

const networkChanged = async () => {
	network = navigator.onLine;
	update();
	if (await NETWORK_TOLD) {
		const { commands } = await import('../player/bindings');
		await commands.networkChanged(network);
		// The app says when it changes, but not to a page that's asleep
		reachable = await commands.serverReachable();
		update();
	}
};
window.addEventListener('online', () => void networkChanged().catch(console.error));
window.addEventListener('offline', () => void networkChanged().catch(console.error));
// Events can be missed while it's hidden, like an app in the background
document.addEventListener('visibilitychange', () => void (document.hidden || networkChanged().catch(console.error)));

if (IN_APP) {
	NATIVE_API.then(async (api) => {
		if (api < 2) return;
		const { commands, events } = await import('../player/bindings');
		await events.serverReachable.listen((e) => {
			reachable = e.payload;
			update();
		});
		// The app's told first, so what it says next counts the network
		if (api >= 4) await commands.networkChanged(navigator.onLine);
		reachable = await commands.serverReachable();
		update();
	}).catch(console.error);
}

export const isOnline = () => online;

/** Calls `listener` when it goes online or off */
export const onOnlineChange = (listener: () => void) => {
	listeners.add(listener);
	return () => void listeners.delete(listener);
};

export const useOnline = () => useSyncExternalStore(onOnlineChange, isOnline);
