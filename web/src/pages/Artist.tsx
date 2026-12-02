import { Center, Loader, Stack, Title } from '@mantine/core';
import { useParams } from 'react-router';
import { useLibrary } from '../utils/maps';
import { AlbumGrid } from '../components/Library/AlbumGrid';
import { TrackList } from '../components/Library/TrackList';

export const Artist = () => {
	const { id } = useParams();
	const { library, error } = useLibrary();

	if (error) {
		return error.toString();
	}

	if (!library) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	const artist = library.artists.get(Number(id));
	if (!artist) {
		return <Center>Artist not found</Center>;
	}

	const tracks = library.tracksArray.filter((t) => t.artistIds.includes(artist.id));
	// Their own albums plus ones they're on
	const albumIds = new Set([
		...[...library.albums.values()].filter((a) => a.artistIds.includes(artist.id)).map((a) => a.id),
		...tracks.flatMap((t) => (t.albumId != null ? [t.albumId] : [])),
	]);
	const albums = [...albumIds]
		.flatMap((albumId) => library.albums.get(albumId) ?? [])
		.sort((a, b) => (b.year ?? 0) - (a.year ?? 0) || a.title.localeCompare(b.title));

	return (
		<Stack p='md'>
			<Title order={2}>{artist.name}</Title>
			{!!albums.length && <AlbumGrid albums={albums} />}
			<TrackList tracks={tracks} />
		</Stack>
	);
};
