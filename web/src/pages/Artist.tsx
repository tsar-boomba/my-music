import { Button, Center, Loader, Stack, Title } from '@mantine/core';
import { TbPlayerPlayFilled } from 'react-icons/tb';
import { PageHeader } from '../components/Library/PageHeader';
import { usePlayback } from '../components/Playback';
import { useParams } from 'react-router';
import { useLibrary } from '../utils/maps';
import { useOfflineShown } from '../utils/downloads';
import { AlbumGrid } from '../components/Library/AlbumGrid';
import { TrackList } from '../components/Library/TrackList';
import { LoadError } from '../components/LoadError';

export const Artist = () => {
	const { id } = useParams();
	const { library, error } = useLibrary();
	const { startSession } = usePlayback();
	const offline = useOfflineShown();

	if (error) {
		return <LoadError error={error} />;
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
		.filter((albumId) => !offline || offline.albums.has(albumId))
		.flatMap((albumId) => library.albums.get(albumId) ?? [])
		.sort((a, b) => (b.year ?? 0) - (a.year ?? 0) || a.title.localeCompare(b.title));

	return (
		<Stack p='md' gap='lg'>
			<PageHeader title={artist.name} subtitle={`${tracks.length} songs`}>
				<Button
					leftSection={<TbPlayerPlayFilled />}
					disabled={!tracks.length}
					onClick={() => startSession({ songs: tracks, start: 0 })}
				>
					Play
				</Button>
			</PageHeader>
			{!!albums.length && (
				<Stack gap='sm'>
					<Title order={4}>Albums</Title>
					<AlbumGrid albums={albums} subtitle={(album) => (album.year ? String(album.year) : '')} />
				</Stack>
			)}
			<Stack gap='xs'>
				<Title order={4}>Songs</Title>
				<TrackList tracks={tracks} />
			</Stack>
		</Stack>
	);
};
