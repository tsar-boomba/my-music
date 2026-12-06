import { apiUrl } from '../api';
import { OFFLINE } from '../inApp';
import { Library } from '../types/Library';
import { mutate } from 'swr';
import { startupMark } from './startup';

// Last library seen, in IndexedDB, so a reload shows it while the fresh one loads
const DB_NAME = 'my-music';
const STORE = 'cache';
const KEY = 'library';

// Bump when Library's shape changes, so an older copy isn't shown to code that expects the new one
const FORMAT = 1;

type Saved = { format: number; etag: string | null; library: Library };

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

/** Reads the saved library. Past `timeoutMs` the page goes on, and gets it once it's read if the server hasn't answered */
export const loadCachedLibrary = (timeoutMs = 1000): Promise<void> => {
	if (OFFLINE || !('indexedDB' in window)) return Promise.resolve();
	let late = false;
	const read = run<Saved | undefined>('readonly', (s) => s.get(KEY)).then(
		(saved) => {
			if (saved?.format !== FORMAT) return;
			cachedLibrary = saved.library;
			savedEtag = saved.etag;
			if (late) mutate<Library>('/library', (current) => current ?? saved.library, { revalidate: false });
		},
		console.warn,
	);
	const timeout = new Promise<void>((r) =>
		setTimeout(() => {
			late = true;
			r();
		}, timeoutMs),
	);
	return Promise.race([read, timeout]);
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
	startupMark('library');
	const etag = res.headers.get('etag');
	if (!etag || etag !== savedEtag) {
		savedEtag = etag;
		run('readwrite', (s) => s.put({ format: FORMAT, etag, library } satisfies Saved, KEY)).catch(console.warn);
	}
	return library;
};
