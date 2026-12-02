import { Anchor, Center, Group, Loader, Stack, Text, Title } from '@mantine/core';
import { Link, useParams } from 'react-router';
import { useLibrary } from '../utils/maps';
import { AlbumCover } from '../components/Playback/AlbumCover';
import { TrackList } from '../components/Library/TrackList';

export const Album = () => {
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

	const album = library.albums.get(Number(id));
	if (!album) {
		return <Center>Album not found</Center>;
	}

	const tracks = library.tracksArray
		.filter((t) => t.albumId === album.id)
		.sort(
			(a, b) =>
				(a.discNo ?? 0) - (b.discNo ?? 0) ||
				(a.trackNo ?? Infinity) - (b.trackNo ?? Infinity) ||
				a.title.localeCompare(b.title),
		);

	return (
		<Stack p='md'>
			<Group align='end' wrap='nowrap'>
				<AlbumCover album={album} size={700} width={180} height={180} />
				<Stack gap={4}>
					<Title order={2}>{album.title}</Title>
					<Group gap='xs'>
						{album.artistIds.map((artistId) => {
							const artist = library.artists.get(artistId);
							return (
								artist && (
									<Anchor key={artistId} component={Link} to={`/artists/${artistId}`}>
										{artist.name}
									</Anchor>
								)
							);
						})}
					</Group>
					<Text c='dimmed'>
						{[album.year, `${tracks.length} songs`].filter(Boolean).join(' · ')}
					</Text>
				</Stack>
			</Group>
			<TrackList tracks={tracks} numbered />
		</Stack>
	);
};
