import { apiUrl } from '../api';
import { OFFLINE } from '../inApp';
import { Library } from '../types/Library';

// Last library seen, in IndexedDB, so a reload shows it while the fresh one loads
const DB_NAME = 'my-music';
const STORE = 'cache';
const KEY = 'library';

// The bundle's url has its hash, so a copy saved by an older build is skipped
const BUILD = import.meta.url;

type Saved = { build: string; etag: string | null; library: Library };

let db: Promise<IDBDatabase> | undefined;
const openDb = () =>
	(db ??= new Promise((resolve, reject) => {
		const req = indexedDB.open(DB_NAME, 1);
		req.onupgradeneeded = () => req.result.createObjectStore(STORE);
		req.onsuccess = () => resolve(req.result);
		req.onerror = () => reject(req.error);
	}));

const run = <T>(mode: IDBTransactionMode, op: (store: IDBObjectStore) => IDBRequest): Promise<T> =>
	openDb().then(
		(db) =>
			new Promise((resolve, reject) => {
				const req = op(db.transaction(STORE, mode).objectStore(STORE));
				req.onsuccess = () => resolve(req.result);
				req.onerror = () => reject(req.error);
			}),
	);

/** Set before the first render, the library to show until the server answers */
export let cachedLibrary: Library | undefined;
let savedEtag: string | null = null;

/** Reads the saved library, giving up after `timeoutMs` so a slow disk can't hold up the page */
export const loadCachedLibrary = (timeoutMs = 300): Promise<void> => {
	if (OFFLINE || !('indexedDB' in window)) return Promise.resolve();
	const read = run<Saved | undefined>('readonly', (s) => s.get(KEY)).then(
		(saved) => {
			if (saved?.build !== BUILD) return;
			cachedLibrary = saved.library;
			savedEtag = saved.etag;
		},
		console.warn,
	);
	return Promise.race([read, new Promise<void>((r) => setTimeout(r, timeoutMs))]);
};

export const clearCachedLibrary = () => {
	cachedLibrary = undefined;
	savedEtag = null;
	if (OFFLINE || !('indexedDB' in window)) return;
	run('readwrite', (s) => s.delete(KEY)).catch(console.warn);
};

/** Fetches the library and saves it when it changed */
export const libraryFetcher = async (path: string): Promise<Library> => {
	const res = await fetch(apiUrl(path), { credentials: 'include' });
	if (res.status === 401) clearCachedLibrary();
	if (!res.ok) throw new Error(`Bad response ${res.status}`);
	const library: Library = await res.json();
	const etag = res.headers.get('etag');
	if (!etag || etag !== savedEtag) {
		savedEtag = etag;
		run('readwrite', (s) => s.put({ build: BUILD, etag, library } satisfies Saved, KEY)).catch(console.warn);
	}
	return library;
};
