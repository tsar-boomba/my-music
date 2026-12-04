import { LibraryTrack } from '../types/LibraryTrack';
import { LibraryMaps } from './maps';

/** Lowercase without accents */
const normalize = (text: string) => text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

/** Query words, "AC/DC" is "ac" and "dc" */
export const queryWords = (query: string) => normalize(query).split(/[^\p{L}\p{N}]+/u).filter(Boolean);

type Field = {
	text: string;
	/** Without spaces or punctuation, so "acdc" finds "AC/DC" */
	compact: string;
	words: string[];
	weight: number;
};

const field = (text: string, weight: number): Field => {
	const words = queryWords(text);
	return { text: normalize(text), compact: words.join(''), words, weight };
};

/** Edits from a to b, a swap counts as one. Anything past max is max + 1 */
const distance = (a: string, b: string, max: number) => {
	if (Math.abs(a.length - b.length) > max) return max + 1;
	let prev2: number[] = [];
	let prev = Array.from({ length: b.length + 1 }, (_, j) => j);
	for (let i = 1; i <= a.length; i++) {
		const row = [i];
		let best = i;
		for (let j = 1; j <= b.length; j++) {
			const cost = a[i - 1] === b[j - 1] ? 0 : 1;
			let d = Math.min(prev[j] + 1, row[j - 1] + 1, prev[j - 1] + cost);
			if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) d = Math.min(d, prev2[j - 2] + 1);
			row.push(d);
			best = Math.min(best, d);
		}
		if (best > max) return max + 1;
		prev2 = prev;
		prev = row;
	}
	return prev[b.length];
};

/** 3 starts a word, 2 is inside one, 1 is a typo or two off, 0 is no match */
const wordScore = (q: string, f: Field) => {
	if (f.words.some((w) => w.startsWith(q))) return 3;
	if (f.text.includes(q) || f.compact.includes(q)) return 2;
	if (q.length < 4) return 0;
	const max = q.length >= 8 ? 2 : 1;
	// The whole word, or its start while it's still being typed
	return f.words.some((w) => distance(q, w, max) <= max || distance(q, w.slice(0, q.length), max) <= max) ? 1 : 0;
};

/** How well some text fits every word, 0 when one doesn't fit */
export const textScore = (words: string[], text: string) => {
	const f = field(text, 1);
	let total = 0;
	for (const q of words) {
		const score = wordScore(q, f);
		if (!score) return 0;
		total += score;
	}
	return total;
};

const indexes = new WeakMap<LibraryMaps, Map<number, Field[]>>();

/** Each track's searchable text, built once per library */
const fieldsFor = (library: LibraryMaps, track: LibraryTrack) => {
	let index = indexes.get(library);
	if (!index) {
		index = new Map();
		indexes.set(library, index);
	}
	let fields = index.get(track.id);
	if (!fields) {
		const album = track.albumId != null ? library.albums.get(track.albumId) : undefined;
		const artistIds = new Set([...track.artistIds, ...(album?.artistIds ?? [])]);
		fields = [
			field(track.title, 1),
			...[...artistIds].flatMap((id) => {
				const name = library.artists.get(id)?.name;
				return name ? [field(name, 0.8)] : [];
			}),
			...(album ? [field(album.title, 0.7)] : []),
			...track.tagIds.flatMap((id) => {
				const name = library.tags.get(id)?.name;
				return name ? [field(name, 0.6)] : [];
			}),
		];
		index.set(track.id, fields);
	}
	return fields;
};

/** Tracks with every tag and fitting every word. Best first unless `keepOrder` */
export const searchTracks = (
	tracks: LibraryTrack[],
	library: LibraryMaps,
	query: string,
	tagIds: number[] = [],
	keepOrder = false,
) => {
	const tagged = tagIds.length ? tracks.filter((t) => tagIds.every((id) => t.tagIds.includes(id))) : tracks;
	const words = queryWords(query);
	if (!words.length) return tagged;

	const scored = tagged.flatMap((track) => {
		const fields = fieldsFor(library, track);
		let total = 0;
		for (const q of words) {
			const best = Math.max(...fields.map((f) => wordScore(q, f) * f.weight));
			if (!best) return [];
			total += best;
		}
		return [{ track, total }];
	});
	if (!keepOrder) scored.sort((a, b) => b.total - a.total);
	return scored.map((s) => s.track);
};

/** Tags some of these tracks have, to offer while searching them */
export const tagsOf = (tracks: LibraryTrack[], library: LibraryMaps) => {
	const ids = new Set(tracks.flatMap((t) => t.tagIds));
	return library.tagsArray.filter((t) => ids.has(t.id));
};
