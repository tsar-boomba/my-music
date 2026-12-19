import { Button, Center, Group, Loader, Stack, Text, Title, UnstyledButton } from '@mantine/core';
import { useState } from 'react';
import { Link } from 'react-router';
import { TbPlus } from 'react-icons/tb';
import { LibraryMaps, artistNames, useLibrary } from '../utils/maps';
import { searchTracks } from '../utils/search';
import { SearchBar } from '../components/SearchBar';
import { useAuth } from '../utils/useAuth';
import { usePlaylists, useRecentPlays } from '../utils/playlists';
import { useOfflineShown } from '../utils/downloads';
import { usePlayback } from '../components/Playback';
import { AlbumCover } from '../components/Playback/AlbumCover';
import { TrackList } from '../components/Library/TrackList';
import { openAddToPlaylist } from '../components/Playlists/AddToPlaylistModal';
import * as classes from '../components/Library/Library.css';
import { LoadError } from '../components/LoadError';

export const Home = () => {
	const { library, error } = useLibrary();
	const { user } = useAuth();
	const [query, setQuery] = useState('');
	const [tagIds, setTagIds] = useState<number[]>([]);

	if (error) {
		return <LoadError error={error} />;
	}

	if (!library || !user) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	// Add order, like the original library
	const songs = [...library.tracksArray].sort(
		(a, b) => a.createdAt.localeCompare(b.createdAt) || a.id - b.id,
	);
	const filtering = !!query.trim() || !!tagIds.length;
	// Best first
	const shown = searchTracks(songs, library, query, tagIds);

	return (
		<Stack p='md' gap='lg'>
			<SearchBar
				query={query}
				onQuery={setQuery}
				tagIds={tagIds}
				onTagIds={setTagIds}
				tags={library.tagsArray}
			/>
			{!filtering && <Playlists />}
			{!filtering && <RecentlyPlayed library={library} />}
			<Stack gap='xs'>
				<Group justify='space-between'>
					<Title order={4}>{filtering ? `${shown.length} Results` : 'All Songs'}</Title>
					{filtering && !!shown.length && (
						<Button variant='light' size='xs' onClick={() => openAddToPlaylist(shown.map((s) => s.id))}>
							Add All to Playlist
						</Button>
					)}
				</Group>
				<TrackList tracks={shown} />
			</Stack>
		</Stack>
	);
};

const Playlists = () => {
	const { data: all } = usePlaylists();
	const offline = useOfflineShown();
	const playlists = offline ? all?.filter((p) => p.trackIds.some((id) => offline.songs.has(id))) : all;

	return (
		<Stack gap='sm'>
			<Group justify='space-between'>
				<Title order={4}>Playlists</Title>
				<Button variant='light' size='xs' leftSection={<TbPlus />} onClick={() => openAddToPlaylist([])}>
					New
				</Button>
			</Group>
			{playlists === undefined ? (
				<Loader size='sm' />
			) : playlists.length ? (
				<div className={classes.shelf}>
					{playlists.map((playlist) => (
						<Link
							key={playlist.id}
							to={`/playlists/${playlist.id}`}
							className={`${classes.tile} ${classes.shelfItem}`}
						>
							<Text fw={700} lineClamp={2}>
								{playlist.name}
							</Text>
							<Text size='sm' c='dimmed'>
								{playlist.trackIds.length} songs
							</Text>
						</Link>
					))}
				</div>
			) : (
				<Text c='dimmed' size='sm'>
					{offline ? 'No playlists downloaded' : 'No playlists yet, add songs to one from their menu'}
				</Text>
			)}
		</Stack>
	);
};

const RecentlyPlayed = ({ library }: { library: LibraryMaps }) => {
	const { data: plays } = useRecentPlays();
	const { startSession } = usePlayback();
	const offline = useOfflineShown();
	const tracks =
		plays?.flatMap((play) => library.tracks.get(play.trackId) ?? []).filter((t) => !offline || offline.songs.has(t.id)) ??
		[];
	if (!tracks.length) return null;

	return (
		<Stack gap='sm'>
			<Title order={4}>Recently Played</Title>
			<div className={classes.shelf}>
				{tracks.map((track, i) => (
					<UnstyledButton
						key={track.id}
						className={classes.shelfItem}
						onClick={() => startSession({ songs: tracks, start: i })}
					>
						<Stack gap={6}>
							<AlbumCover
								track={track}
								album={track.albumId != null ? library.albums.get(track.albumId) : undefined}
							/>
							<div>
								<Text size='sm' fw={600} truncate>
									{track.title}
								</Text>
								<Text size='xs' c='dimmed' truncate>
									{artistNames(library, track)}
								</Text>
							</div>
						</Stack>
					</UnstyledButton>
				))}
			</div>
		</Stack>
	);
};
