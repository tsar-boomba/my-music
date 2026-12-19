import { useSyncExternalStore } from 'react';
import { mutate } from 'swr';
import { IN_APP, NATIVE_API } from '../inApp';

// Whether the server can be reached. The device having no network says it
// can't for sure, having one says nothing, so the app checks the server too
let online = navigator.onLine;
const listeners = new Set<() => void>();

const set = (next: boolean) => {
	if (next === online) return;
	online = next;
	listeners.forEach((listener) => listener());
	// Back, what's shown is asked for again
	if (next) mutate(() => true);
};

// Older apps only know what they check themselves
const NETWORK_TOLD = IN_APP ? NATIVE_API.then((api) => api >= 4) : Promise.resolve(false);

const network = async () => {
	if (!navigator.onLine) set(false);
	// Outside the app the network's all there is to go by
	else if (!IN_APP) set(true);
	if (await NETWORK_TOLD) {
		const { commands } = await import('../player/bindings');
		await commands.networkChanged(navigator.onLine);
	}
};
window.addEventListener('online', () => void network().catch(console.error));
window.addEventListener('offline', () => void network().catch(console.error));

if (IN_APP) {
	NATIVE_API.then(async (api) => {
		if (api < 2) return;
		const { commands, events } = await import('../player/bindings');
		await events.serverReachable.listen((e) => set(e.payload));
		// The app's told first, so what it says next counts the network
		if (api >= 4) await commands.networkChanged(navigator.onLine);
		set(await commands.serverReachable());
	}).catch(console.error);
}

export const isOnline = () => online;

/** Calls `listener` when it goes online or off */
export const onOnlineChange = (listener: () => void) => {
	listeners.add(listener);
	return () => void listeners.delete(listener);
};

export const useOnline = () => useSyncExternalStore(onOnlineChange, isOnline);
