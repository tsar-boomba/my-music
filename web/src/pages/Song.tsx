import { Anchor, Button, Center, Loader, Stack } from '@mantine/core';
import { TbPlayerPlayFilled, TbShare } from 'react-icons/tb';
import { Link, useParams } from 'react-router';
import { PageHeader } from '../components/Library/PageHeader';
import { TrackList } from '../components/Library/TrackList';
import { LoadError } from '../components/LoadError';
import { usePlayback } from '../components/Playback';
import { AlbumCover } from '../components/Playback/AlbumCover';
import { openShare } from '../components/Sharing/ShareModal';
import { useLibrary } from '../utils/maps';

/** Where a shared song's link brings users */
export const Song = () => {
	const { id } = useParams();
	const { library, error } = useLibrary();
	const { startSession } = usePlayback();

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

	const track = library.tracks.get(Number(id));
	if (!track) {
		return <Center>Song not found</Center>;
	}
	const album = track.albumId != null ? library.albums.get(track.albumId) : undefined;
	const links = [
		...track.artistIds.flatMap((artistId) => {
			const artist = library.artists.get(artistId);
			return artist ? [{ to: `/artists/${artistId}`, name: artist.name }] : [];
		}),
		...(album ? [{ to: `/albums/${album.id}`, name: album.title }] : []),
	];

	return (
		<Stack p='md' gap='lg'>
			<PageHeader
				art={<AlbumCover track={track} album={album} size={700} w='min(100%, 220px)' />}
				title={track.title}
				subtitle={links.flatMap(({ to, name }, i) => [
					i ? ' · ' : '',
					<Anchor key={to} component={Link} to={to} inherit fw={600}>
						{name}
					</Anchor>,
				])}
			>
				<Button leftSection={<TbPlayerPlayFilled />} onClick={() => startSession({ songs: [track], start: 0 })}>
					Play
				</Button>
				<Button
					variant='light'
					color='gray'
					leftSection={<TbShare />}
					onClick={() => openShare({ kind: 'track', id: track.id, title: track.title })}
				>
					Share
				</Button>
			</PageHeader>
			<TrackList tracks={[track]} />
		</Stack>
	);
};
