import {
	Button,
	Center,
	Group,
	Loader,
	Paper,
	ScrollArea,
	Stack,
	Text,
	TextInput,
	Title,
	UnstyledButton,
} from '@mantine/core';
import { Tag } from '../components/Tag';
import { useViewportSize } from '@mantine/hooks';
import { useState } from 'react';
import { useNavigate } from 'react-router';
import { TbPlus, TbSearch } from 'react-icons/tb';
import { MOBILE_WIDTH } from '../components/Layout';
import { LibraryMaps, matches, useLibrary } from '../utils/maps';
import { useAuth } from '../utils/useAuth';
import { usePlaylists, useRecentPlays } from '../utils/playlists';
import { usePlayback } from '../components/Playback';
import { AlbumCover } from '../components/Playback/AlbumCover';
import { TrackList } from '../components/Library/TrackList';
import { openAddToPlaylist } from '../components/Playlists/AddToPlaylistModal';

export const Home = () => {
	const { library, error } = useLibrary();
	const { user } = useAuth();
	const { width } = useViewportSize();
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
			(!search || matches(song, search, library)) &&
			tagIds.every((id) => song.tagIds.includes(Number(id))),
	);

	return (
		<Stack p='md'>
			<TextInput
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
			<Group justify='space-between'>
				<Title order={4}>{filtering ? `${shown.length} Results` : 'All Songs'}</Title>
				{filtering && !!shown.length && (
					<Button variant='default' size='xs' onClick={() => openAddToPlaylist(shown.map((s) => s.id))}>
						Add All to Playlist
					</Button>
				)}
			</Group>
			<TrackList tracks={shown} wrap={width > MOBILE_WIDTH} />
		</Stack>
	);
};

const Playlists = () => {
	const { data: playlists } = usePlaylists();
	const navigate = useNavigate();

	return (
		<Stack gap='xs'>
			<Group justify='space-between'>
				<Title order={4}>Playlists</Title>
				<Button variant='default' size='xs' leftSection={<TbPlus />} onClick={() => openAddToPlaylist([])}>
					New
				</Button>
			</Group>
			{playlists === undefined ? (
				<Loader size='sm' />
			) : playlists.length ? (
				<Group gap='sm'>
					{playlists.map((playlist) => (
						<UnstyledButton key={playlist.id} onClick={() => navigate(`/playlists/${playlist.id}`)}>
							<Paper withBorder shadow='sm' p='sm'>
								<Text fw={600}>{playlist.name}</Text>
								<Text size='sm' c='dimmed'>
									{playlist.trackIds.length} songs
								</Text>
							</Paper>
						</UnstyledButton>
					))}
				</Group>
			) : (
				<Text c='dimmed'>No playlists yet, add songs to one from their menu</Text>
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
		<Stack gap='xs'>
			<Title order={4}>Recently Played</Title>
			<ScrollArea type='auto' offsetScrollbars>
				<Group gap='md' wrap='nowrap' align='start'>
					{tracks.map((track, i) => (
						<UnstyledButton key={track.id} onClick={() => startSession({ songs: tracks, start: i })}>
							<Stack gap={4} w={120}>
								<AlbumCover
									track={track}
									album={track.albumId != null ? library.albums.get(track.albumId) : undefined}
									width={120}
									height={120}
								/>
								<Text size='sm' lineClamp={2}>
									{track.title}
								</Text>
							</Stack>
						</UnstyledButton>
					))}
				</Group>
			</ScrollArea>
		</Stack>
	);
};
