import { useSyncExternalStore } from 'react';
import { mutate } from 'swr';
import { IN_APP, NATIVE_API } from '../inApp';

// Whether the app can reach the server. Always outside the app, and in builds
// too old to say
let online = true;
const listeners = new Set<() => void>();

const set = (next: boolean) => {
	if (next === online) return;
	online = next;
	listeners.forEach((listener) => listener());
	// Back, what's shown is asked for again
	if (next) mutate(() => true);
};

if (IN_APP) {
	NATIVE_API.then(async (api) => {
		if (api < 2) return;
		const { commands, events } = await import('../player/bindings');
		await events.serverReachable.listen((e) => set(e.payload));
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
