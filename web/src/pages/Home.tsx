import { Button, Center, Group, Loader, Stack, Text, TextInput, Title, UnstyledButton } from '@mantine/core';
import { Tag } from '../components/Tag';
import { useState } from 'react';
import { Link } from 'react-router';
import { TbPlus, TbSearch } from 'react-icons/tb';
import { LibraryMaps, artistNames, matches, useLibrary } from '../utils/maps';
import { useAuth } from '../utils/useAuth';
import { usePlaylists, useRecentPlays } from '../utils/playlists';
import { usePlayback } from '../components/Playback';
import { AlbumCover } from '../components/Playback/AlbumCover';
import { TrackList } from '../components/Library/TrackList';
import { openAddToPlaylist } from '../components/Playlists/AddToPlaylistModal';
import * as classes from '../components/Library/Library.css';

export const Home = () => {
	const { library, error } = useLibrary();
	const { user } = useAuth();
	const [query, setQuery] = useState('');
	const [tagIds, setTagIds] = useState<string[]>([]);

	if (error) {
		return error.toString();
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
	const search = query.trim().toLowerCase();
	const filtering = !!search || !!tagIds.length;
	const shown = songs.filter(
		(song) =>
			(!search || matches(song, search, library)) && tagIds.every((id) => song.tagIds.includes(Number(id))),
	);

	return (
		<Stack p='md' gap='lg'>
			<TextInput
				variant='filled'
				size='md'
				leftSection={<TbSearch />}
				placeholder='Search songs, artists and albums'
				value={query}
				onChange={(e) => setQuery(e.target.value)}
			/>
			{!!library.tagsArray.length && (
				<Group gap='xs'>
					{library.tagsArray.map((tag) => {
						const id = String(tag.id);
						const on = tagIds.includes(id);
						return (
							<Tag
								key={tag.id}
								tag={tag}
								selected={on}
								onClick={() => setTagIds(on ? tagIds.filter((t) => t !== id) : [...tagIds, id])}
							/>
						);
					})}
				</Group>
			)}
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
	const { data: playlists } = usePlaylists();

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
					No playlists yet, add songs to one from their menu
				</Text>
			)}
		</Stack>
	);
};

const RecentlyPlayed = ({ library }: { library: LibraryMaps }) => {
	const { data: plays } = useRecentPlays();
	const { startSession } = usePlayback();
	const tracks = plays?.flatMap((play) => library.tracks.get(play.trackId) ?? []) ?? [];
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
