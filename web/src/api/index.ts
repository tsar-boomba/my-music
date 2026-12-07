import { OFFLINE } from '../inApp';
import { offlineCoverUrl, offlineFetch } from './offline';

export const HOST = location.host;
export const BASE_URL = import.meta.env.DEV ? `http://${HOST}` : ''; // TODO: get base path from cookie?

export const apiUrl = (path: string) => `${BASE_URL}/api${path}`;
/** Always pass prefer, else a transcode finishing mid-song swaps the file under the player */
/** `version` is the file's, so a song whose file changed isn't played from an old copy */
export const streamUrl = (trackId: number, prefer: string, version?: number) =>
	apiUrl(`/tracks/${trackId}/stream?prefer=${prefer}${version != null ? `&v=${version}` : ''}`);
/** Covers have 300 and 700 sizes, the closest one at least this big is served */
export const assetUrl = (assetId: number, size?: number) =>
	OFFLINE ? offlineCoverUrl(assetId) : apiUrl(`/assets/${assetId}${size ? `?size=${size}` : ''}`);
export const staticUrl = (path: string) => `${BASE_URL}${path}`;

export const fetcher = <JSON = unknown>(url: string): Promise<JSON> =>
	fetch(url, { credentials: 'include' }).then((res) => {
		if (res.ok) {
			return res.json();
		} else {
			throw new Error(`Bad response ${res.status}`);
		}
	});

export const apiFetcher = <JSON = unknown>(path: string): Promise<JSON> =>
	OFFLINE ? offlineFetch<JSON>(path) : fetcher<JSON>(apiUrl(path));

/** Sends JSON with the auth cookie, throws the server's message on failure */
export const apiSend = async <T = void>(path: string, method: string, body?: unknown): Promise<T> => {
	if (OFFLINE) throw new Error("You're offline, changes need the server");
	const res = await fetch(apiUrl(path), {
		method,
		credentials: 'include',
		headers: body === undefined ? undefined : { 'content-type': 'application/json' },
		body: body === undefined ? undefined : JSON.stringify(body),
	});
	if (!res.ok) throw new Error((await res.text()) || `Bad response ${res.status}`);
	const text = await res.text();
	return (text ? JSON.parse(text) : undefined) as T;
};

/** An image file as the album's cover */
export const uploadAlbumCover = async (albumId: number, file: Blob) => {
	if (OFFLINE) throw new Error("You're offline, changes need the server");
	const res = await fetch(apiUrl(`/albums/${albumId}/cover`), {
		method: 'PUT',
		credentials: 'include',
		headers: { 'content-type': file.type || 'application/octet-stream' },
		body: file,
	});
	if (!res.ok) throw new Error((await res.text()) || `Bad response ${res.status}`);
};
