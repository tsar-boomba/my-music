import { useSyncExternalStore } from 'react';
import { IN_APP, NATIVE_API } from '../inApp';
import type { DownloadStatus, Pin } from '../player/bindings';
import { LibraryTrack } from '../types/LibraryTrack';

export type { Pin } from '../player/bindings';

type Downloads = {
	/** Unset outside the app, or in builds without downloads */
	status: DownloadStatus | null;
	/** Songs on the device */
	ids: Set<number>;
	/** What the app understands, single songs are 4 */
	api: number;
};

let state: Downloads = { status: null, ids: new Set(), api: 0 };
const listeners = new Set<() => void>();
let started = false;

const set = (next: Partial<Downloads>) => {
	state = { ...state, ...next };
	listeners.forEach((listener) => listener());
};

const bindings = () => import('../player/bindings');

/** Listens for changes, refetching the ids when the songs on the device change */
const start = async () => {
	const api = await NATIVE_API;
	if (!IN_APP || api < 2) return;
	set({ api });
	const { commands, events } = await bindings();
	let version: number | null = null;
	const update = async (status: DownloadStatus) => {
		set({ status });
		if (status.version === version) return;
		version = status.version;
		set({ ids: new Set(await commands.downloadedTracks()) });
	};
	events.downloadsUpdate.listen((e) => update(e.payload));
	update(await commands.downloadsStatus()).catch(console.error);
};

const subscribe = (listener: () => void) => {
	if (!started) {
		started = true;
		start().catch(console.error);
	}
	listeners.add(listener);
	return () => void listeners.delete(listener);
};

export const useDownloads = () => useSyncExternalStore(subscribe, () => state);

export const samePin = (a: Pin, b: Pin) => a.type === b.type && ('id' in a ? a.id : null) === ('id' in b ? b.id : null);

export const isPinned = (status: DownloadStatus, pin: Pin) => status.pins.some((p) => samePin(p, pin));

export const setPinned = async (pin: Pin, on: boolean) => {
	const { commands } = await bindings();
	await commands.downloadsPin(pin, on);
};

export const setOriginals = async (on: boolean) => {
	const { commands } = await bindings();
	await commands.downloadsOriginals(on);
};

/** Checks the server for changes to what's kept */
export const syncDownloads = async () => {
	const { commands } = await bindings();
	await commands.downloadsStatus();
};

export const formatSize = (bytes: number) =>
	// A tiny one isn't nothing
	bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${bytes > 0 ? Math.max(1, Math.round(bytes / 1e6)) : 0} MB`;

/** Opus unless originals are asked for, whichever there is otherwise. As the app picks */
const downloadedAs = (track: LibraryTrack, originals: boolean) => {
	const find = (kind: string) => track.renditions.find((r) => r.kind === kind);
	return originals ? (find('original') ?? find('opus')) : (find('opus') ?? find('original'));
};

/** Bytes these songs take downloaded, leaving out ones in `skip` */
export const downloadSize = (tracks: LibraryTrack[], originals: boolean, skip = new Set<number>()) =>
	[...new Map(tracks.map((t) => [t.id, t])).values()]
		.filter((t) => !skip.has(t.id))
		.reduce((sum, t) => sum + (downloadedAs(t, originals)?.size ?? 0), 0);
