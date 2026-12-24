import { useMemo, useSyncExternalStore } from 'react';
import { IN_APP, NATIVE_API } from '../inApp';
import type { DownloadStatus, Pin } from '../player/bindings';
import { LibraryTrack } from '../types/LibraryTrack';
import { streamUrl } from '../api';
import { useLibrary } from './maps';
import { isOnline, onOnlineChange, useOnline } from './online';

export type { Pin } from '../player/bindings';

type Downloads = {
	/** Unset outside the app, or in builds without downloads */
	status: DownloadStatus | null;
	/** Songs on the device */
	ids: Set<number>;
	/** Stream urls of songs kept from playing them, as of going offline */
	cached: Set<string>;
};

let state: Downloads = { status: null, ids: new Set(), cached: new Set() };
const listeners = new Set<() => void>();
let started = false;

const set = (next: Partial<Downloads>) => {
	state = { ...state, ...next };
	listeners.forEach((listener) => listener());
};

const bindings = () => import('../player/bindings');

/** What's kept from streaming, which only matters offline */
const refreshCached = async () => {
	if ((await NATIVE_API) < 3) return;
	const { commands } = await bindings();
	set({ cached: new Set(await commands.cachedSongs()) });
};

/** Listens for changes, refetching the ids when the songs on the device change */
const start = async () => {
	if (!IN_APP) return;
	onOnlineChange(() => void (isOnline() || refreshCached().catch(console.error)));
	if (!isOnline()) refreshCached().catch(console.error);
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

/** Offline, the songs that can play: downloaded, or kept from streaming them.
 * Null online, when they all can */
export const usePlayableIds = (): Set<number> | null => {
	const online = useOnline();
	const { ids, cached } = useDownloads();
	const { library } = useLibrary();
	return useMemo(() => {
		if (online || !library) return null;
		const playable = new Set(ids);
		if (cached.size) {
			for (const track of library.tracksArray) {
				if (track.renditions.some((r) => cached.has(streamUrl(track.id, r.kind, r.assetId)))) {
					playable.add(track.id);
				}
			}
		}
		return playable;
	}, [online, ids, cached, library]);
};

/** Offline only songs on the device play */
export const usePlayable = () => {
	const playable = usePlayableIds();
	return (trackId: number) => !playable || playable.has(trackId);
};

/** Offline, the albums, artists and songs worth showing: ones with something on the device. Null online */
export const useOfflineShown = () => {
	const playable = usePlayableIds();
	const { library } = useLibrary();
	return useMemo(() => {
		if (!playable || !library) return null;
		const ids = playable;
		const tracks = library.tracksArray.filter((t) => ids.has(t.id));
		const albums = new Set(tracks.flatMap((t) => t.albumId ?? []));
		const artists = new Set(
			tracks.flatMap((t) => [
				...t.artistIds,
				...(t.albumId != null ? (library.albums.get(t.albumId)?.artistIds ?? []) : []),
			]),
		);
		return { albums, artists, songs: ids };
	}, [playable, library]);
};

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

/** Keeps the most played and newest songs too */
export const setTop = async (on: boolean) => {
	const { commands } = await bindings();
	await commands.downloadsTop(on);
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
