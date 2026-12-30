import { Anchor, Button, Center, Loader, Stack } from '@mantine/core';
import { TbPlayerPlayFilled, TbShare } from 'react-icons/tb';
import { Link, useParams } from 'react-router';
import { useState } from 'react';
import { useLibrary } from '../utils/maps';
import { searchTracks, tagsOf } from '../utils/search';
import { SearchBar } from '../components/SearchBar';
import { DownloadButton } from '../components/DownloadButton';
import { AlbumCover } from '../components/Playback/AlbumCover';
import { TrackList } from '../components/Library/TrackList';
import { openEditAlbumModal } from '../components/Library/EditAlbumModal';
import { useAuth } from '../utils/useAuth';
import { PageHeader } from '../components/Library/PageHeader';
import { usePlayback } from '../components/Playback';
import { LoadError } from '../components/LoadError';
import { openShare } from '../components/Sharing/ShareModal';

export const Album = () => {
	const { id } = useParams();
	const { library, error } = useLibrary();
	const { user } = useAuth({ allowAnon: true });
	const { startSession } = usePlayback();
	const [query, setQuery] = useState('');
	const [tagIds, setTagIds] = useState<number[]>([]);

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
		<Stack p='md' gap='lg'>
			<PageHeader
				art={<AlbumCover album={album} size={700} w='min(100%, 220px)' />}
				title={album.title}
				subtitle={[
					...album.artistIds.flatMap((artistId) => {
						const artist = library.artists.get(artistId);
						return artist
							? [
									<Anchor key={artistId} component={Link} to={`/artists/${artistId}`} inherit fw={600}>
										{artist.name}
									</Anchor>,
								]
							: [];
					}),
					album.year,
					`${tracks.length} songs`,
				]
					.filter(Boolean)
					.flatMap((part, i) => (i ? [' · ', part] : [part]))}
			>
				<Button
					leftSection={<TbPlayerPlayFilled />}
					disabled={!tracks.length}
					onClick={() => startSession({ songs: tracks, start: 0 })}
				>
					Play
				</Button>
				<DownloadButton pin={{ type: 'album', id: album.id }} name={album.title} trackIds={tracks.map((t) => t.id)} />
				{user && (
					<Button
						variant='light'
						color='gray'
						leftSection={<TbShare />}
						onClick={() => openShare({ kind: 'album', id: album.id, title: album.title })}
					>
						Share
					</Button>
				)}
				{user?.admin && (
					<Button variant='light' color='gray' onClick={() => openEditAlbumModal(album)}>
						Edit
					</Button>
				)}
			</PageHeader>
			{tracks.length > 1 && (
				<SearchBar
					size='sm'
					placeholder='Search this album'
					query={query}
					onQuery={setQuery}
					tagIds={tagIds}
					onTagIds={setTagIds}
					tags={tagsOf(tracks, library)}
				/>
			)}
			<TrackList tracks={searchTracks(tracks, library, query, tagIds, true)} numbered />
		</Stack>
	);
};
