import { apiFetcher } from '../api';

// Last answers to requests the common pages make, shown while they're asked
// again instead of a spinner
const PREFIX = 'saved:';
const read = new Map<string, unknown>();

/** The last answer for `path`, read once */
export const saved = <T>(path: string): T | undefined => {
	if (!read.has(path)) {
		try {
			read.set(path, JSON.parse(localStorage.getItem(PREFIX + path) ?? 'null') ?? undefined);
		} catch {
			read.set(path, undefined);
		}
	}
	return read.get(path) as T | undefined;
};

/** Like apiFetcher, keeping the answer for next time */
export const savedFetcher = async <T>(path: string): Promise<T> => {
	const data = await apiFetcher<T>(path);
	try {
		localStorage.setItem(PREFIX + path, JSON.stringify(data));
	} catch (e) {
		console.warn(e);
	}
	return data;
};

/** Signed out, none of it is for whoever signs in next */
export const clearSaved = () => {
	read.clear();
	for (const key of Object.keys(localStorage)) {
		if (key.startsWith(PREFIX)) localStorage.removeItem(key);
	}
};
