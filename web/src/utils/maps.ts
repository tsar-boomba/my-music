import useSWR, { KeyedMutator } from 'swr';
import { useMemo } from 'react';
import { apiFetcher } from '../api';
import { Library } from '../types/Library';
import { LibraryTrack } from '../types/LibraryTrack';
import { LibraryAlbum } from '../types/LibraryAlbum';
import { Artist } from '../types/Artist';
import { Tag } from '../types/Tag';
import { Rendition } from '../types/Rendition';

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
	const { data, error, mutate } = useSWR<Library>('/library', apiFetcher);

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

	return { library, error, mutate };
};

/** Title, artists or album, query lowercased */
export const matches = (track: LibraryTrack, query: string, library: LibraryMaps) => {
	const album = track.albumId != null ? library.albums.get(track.albumId)?.title : undefined;
	const artists = track.artistIds.map((id) => library.artists.get(id)?.name);
	return [track.title, album, ...artists].some((text) => text?.toLowerCase().includes(query));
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
