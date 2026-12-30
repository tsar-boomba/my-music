import {
	ActionIcon,
	Button,
	Center,
	Group,
	Loader,
	Menu,
	SegmentedControl,
	Stack,
	Switch,
	Text,
	TextInput,
} from '@mantine/core';
import { modals } from '@mantine/modals';
import { useState } from 'react';
import { useNavigate, useParams } from 'react-router';
import { TbDots, TbPencil, TbPlayerPlayFilled, TbPlus, TbShare, TbTrash } from 'react-icons/tb';
import { PageHeader } from '../components/Library/PageHeader';
import { openAddSongs } from '../components/Playlists/AddSongsModal';
import { showError } from '../utils/showError';
import { useLibrary } from '../utils/maps';
import { searchTracks, tagsOf } from '../utils/search';
import { SearchBar } from '../components/SearchBar';
import { DownloadButton } from '../components/DownloadButton';
import { deletePlaylist, updatePlaylist, usePlaylists } from '../utils/playlists';
import { ListActions, TrackList } from '../components/Library/TrackList';
import { usePlayback } from '../components/Playback';
import { LoadError } from '../components/LoadError';
import { openShare } from '../components/Sharing/ShareModal';

export const Playlist = () => {
	const { id } = useParams();
	const { library, error } = useLibrary();
	const { data: playlists, error: playlistsError, isLoading } = usePlaylists();
	const { startSession } = usePlayback();
	const navigate = useNavigate();
	const [renaming, setRenaming] = useState<string | null>(null);
	const [query, setQuery] = useState('');
	const [tagIds, setTagIds] = useState<number[]>([]);

	// A saved copy is still worth showing when the server can't be reached
	if (error || (playlistsError && !playlists)) {
		return <LoadError error={error ?? playlistsError} />;
	}

	const playlist = playlists?.find((p) => p.id === Number(id));
	if (!library || !playlists || (!playlist && isLoading)) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	if (!playlist) {
		return <Center>Playlist not found</Center>;
	}

	// Songs the library doesn't have (yet) aren't shown, so rows map back to their spot in the playlist
	const shown = playlist.trackIds.flatMap((trackId, at) => {
		const track = library.tracks.get(trackId);
		return track ? [{ track, at }] : [];
	});
	const tracks = shown.map((s) => s.track);
	const setTrackIds = (trackIds: number[]) => updatePlaylist(playlist.id, { trackIds }).catch(showError);
	// Not on the saved copy, it'd undo changes made since
	const actions: ListActions | undefined = isLoading ? undefined : {
		reorder: (from, to) => {
			const ids = [...playlist.trackIds];
			const [moved] = ids.splice(shown[from].at, 1);
			ids.splice(shown[to].at, 0, moved);
			setTrackIds(ids);
		},
		remove: (indices) => {
			const at = new Set(indices.map((i) => shown[i].at));
			setTrackIds(playlist.trackIds.filter((_, i) => !at.has(i)));
		},
	};

	const rename = async () => {
		if (!renaming?.trim()) return;
		await updatePlaylist(playlist.id, { name: renaming }).catch(showError);
		setRenaming(null);
	};

	const confirmDelete = () =>
		modals.openConfirmModal({
			title: `Delete ${playlist.name}`,
			centered: true,
			children: <Text size='sm'>The songs stay in the library.</Text>,
			labels: { confirm: 'Delete', cancel: 'Cancel' },
			confirmProps: { color: 'red' },
			onConfirm: async () => {
				await deletePlaylist(playlist.id).catch(showError);
				navigate('/');
			},
		});

	return (
		<Stack p='md' gap='lg'>
			{renaming === null ? (
				<PageHeader title={playlist.name} subtitle={`${tracks.length} songs`}>
					<Button
						leftSection={<TbPlayerPlayFilled />}
						disabled={!tracks.length}
						onClick={() => startSession({ songs: tracks, start: 0 })}
					>
						Play
					</Button>
					<Button
						variant='light'
						color='gray'
						leftSection={<TbPlus />}
						onClick={() => openAddSongs(playlist)}
					>
						Add Songs
					</Button>
					<DownloadButton pin={{ type: 'playlist', id: playlist.id }} name={playlist.name} trackIds={playlist.trackIds} />
					<Menu position='bottom-end'>
						<Menu.Target>
							<ActionIcon size='input-sm' variant='light' color='gray' aria-label='More'>
								<TbDots />
							</ActionIcon>
						</Menu.Target>
						<Menu.Dropdown>
							<Menu.Item leftSection={<TbPencil />} onClick={() => setRenaming(playlist.name)}>
								Rename
							</Menu.Item>
							<Menu.Item
								leftSection={<TbShare />}
								onClick={() => openShare({ kind: 'playlist', id: playlist.id, title: playlist.name })}
							>
								Share
							</Menu.Item>
							<Menu.Item leftSection={<TbTrash />} c='red' onClick={confirmDelete}>
								Delete
							</Menu.Item>
						</Menu.Dropdown>
					</Menu>
				</PageHeader>
			) : (
				<Group align='end'>
					<TextInput
						flex='1 1 200px'
						label='Name'
						value={renaming}
						onChange={(e) => setRenaming(e.target.value)}
					/>
					<Button onClick={rename} disabled={!renaming.trim()}>
						Save
					</Button>
					<Button variant='light' color='gray' onClick={() => setRenaming(null)}>
						Cancel
					</Button>
				</Group>
			)}
			{playlist.radioPath && (
				<Group gap='xs'>
					<Switch
						label='Radio station'
						checked={playlist.radio}
						onChange={(e) =>
							updatePlaylist(playlist.id, {
								radio: e.currentTarget.checked,
							}).catch(showError)
						}
					/>
					{playlist.radio && (
						<>
							<SegmentedControl
								size='xs'
								data={['In order', 'Shuffle']}
								value={playlist.radioShuffle ? 'Shuffle' : 'In order'}
								onChange={(v) =>
									updatePlaylist(playlist.id, {
										radioShuffle: v === 'Shuffle',
									}).catch(showError)
								}
							/>
							<Text size='sm' c='dimmed'>
								{playlist.radioPath}
							</Text>
						</>
					)}
				</Group>
			)}
			{tracks.length > 1 && (
				<SearchBar
					size='sm'
					placeholder='Search this playlist'
					query={query}
					onQuery={setQuery}
					tagIds={tagIds}
					onTagIds={setTagIds}
					tags={tagsOf(tracks, library)}
				/>
			)}
			{/* Moving and removing go by place in the whole list */}
			{query.trim() || tagIds.length ? (
				<TrackList tracks={searchTracks(tracks, library, query, tagIds, true)} />
			) : (
				<TrackList tracks={tracks} actions={actions} />
			)}
		</Stack>
	);
};
