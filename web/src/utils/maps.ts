import useSWR, { KeyedMutator } from 'swr';
import { useMemo } from 'react';
import { apiFetcher } from '../api';
import { Library } from '../types/Library';
import { LibraryTrack } from '../types/LibraryTrack';
import { LibraryAlbum } from '../types/LibraryAlbum';
import { Artist } from '../types/Artist';
import { Tag } from '../types/Tag';
import { Rendition } from '../types/Rendition';
import { OFFLINE } from '../inApp';
import { cachedLibrary, libraryFetcher } from './libraryCache';

export type LibraryMaps = {
	tracksArray: LibraryTrack[];
	tracks: Map<number, LibraryTrack>;
	albums: Map<number, LibraryAlbum>;
	artists: Map<number, Artist>;
	tagsArray: Tag[];
	tags: Map<number, Tag>;
};

const byId = <T extends { id: number }>(items: T[]) =>
	new Map(items.map((item) => [item.id, item]));

export const useLibrary = (): {
	library?: LibraryMaps;
	error: unknown;
	mutate: KeyedMutator<Library>;
} => {
	// The saved copy shows right away, then the fresh one replaces it
	const { data, error, mutate } = useSWR<Library>('/library', OFFLINE ? apiFetcher : libraryFetcher, {
		fallbackData: cachedLibrary,
	});

	const library = useMemo(
		() =>
			data && {
				tracksArray: data.tracks,
				tracks: byId(data.tracks),
				albums: byId(data.albums),
				artists: byId(data.artists),
				tagsArray: data.tags,
				tags: byId(data.tags),
			},
		[data],
	);

	// A saved copy is still worth showing when the server can't be reached
	return { library, error: library ? undefined : error, mutate };
};

// Same choice the server makes for /tracks/{id}/stream
export const pickRendition = (
	renditions: Rendition[],
	preferOriginal = false,
): Rendition | undefined => {
	const find = (kind: string) => renditions.find((r) => r.kind === kind);
	return preferOriginal
		? (find('original') ?? find('opus'))
		: (find('opus') ?? find('original'));
};

/** "A, B", empty when there are none */
export const artistNames = (library: LibraryMaps, track: LibraryTrack) =>
	track.artistIds
		.map((id) => library.artists.get(id)?.name)
		.filter(Boolean)
		.join(', ');
