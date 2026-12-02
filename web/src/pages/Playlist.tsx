import {
	Button,
	Center,
	Group,
	Loader,
	SegmentedControl,
	Stack,
	Switch,
	Text,
	TextInput,
	Title,
} from '@mantine/core';
import { modals } from '@mantine/modals';
import { useState } from 'react';
import { useNavigate, useParams } from 'react-router';
import { TbPlayerPlay, TbPlus } from 'react-icons/tb';
import { openAddSongs } from '../components/Playlists/AddSongsModal';
import { useLibrary } from '../utils/maps';
import { deletePlaylist, updatePlaylist, usePlaylists } from '../utils/playlists';
import { ListActions, TrackList } from '../components/Library/TrackList';
import { usePlayback } from '../components/Playback';

export const Playlist = () => {
	const { id } = useParams();
	const { library, error } = useLibrary();
	const { data: playlists, error: playlistsError } = usePlaylists();
	const { startSession } = usePlayback();
	const navigate = useNavigate();
	const [renaming, setRenaming] = useState<string | null>(null);

	if (error || playlistsError) {
		return (error ?? playlistsError).toString();
	}

	if (!library || !playlists) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	const playlist = playlists.find((p) => p.id === Number(id));
	if (!playlist) {
		return <Center>Playlist not found</Center>;
	}

	const tracks = playlist.trackIds.flatMap((trackId) => library.tracks.get(trackId) ?? []);
	const setTrackIds = (trackIds: number[]) => updatePlaylist(playlist.id, { trackIds }).catch(console.error);
	const actions: ListActions = {
		reorder: (from, to) => {
			const ids = [...playlist.trackIds];
			ids.splice(to, 0, ...ids.splice(from, 1));
			setTrackIds(ids);
		},
		remove: (index) => setTrackIds(playlist.trackIds.filter((_, i) => i !== index)),
	};

	const rename = async () => {
		if (!renaming?.trim()) return;
		await updatePlaylist(playlist.id, { name: renaming }).catch(console.error);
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
				await deletePlaylist(playlist.id).catch(console.error);
				navigate('/');
			},
		});

	return (
		<Stack p='md'>
			{renaming === null ? (
				<Title order={2}>{playlist.name}</Title>
			) : (
				<Group align='end'>
					<TextInput label='Name' value={renaming} onChange={(e) => setRenaming(e.target.value)} />
					<Button onClick={rename} disabled={!renaming.trim()}>
						Save
					</Button>
					<Button variant='default' onClick={() => setRenaming(null)}>
						Cancel
					</Button>
				</Group>
			)}
			<Group gap='xs'>
				<Button
					leftSection={<TbPlayerPlay />}
					disabled={!tracks.length}
					onClick={() => startSession({ songs: tracks, start: 0 })}
				>
					Play
				</Button>
				<Button variant='default' leftSection={<TbPlus />} onClick={() => openAddSongs(playlist)}>
					Add Songs
				</Button>
				<Button variant='default' onClick={() => setRenaming(playlist.name)}>
					Rename
				</Button>
				<Button variant='default' color='red' onClick={confirmDelete}>
					Delete
				</Button>
				<Text c='dimmed'>{tracks.length} songs</Text>
			</Group>
			{playlist.radioPath && (
				<Group gap='xs'>
					<Switch
						label='Radio station'
						checked={playlist.radio}
						onChange={(e) => updatePlaylist(playlist.id, { radio: e.currentTarget.checked }).catch(console.error)}
					/>
					{playlist.radio && (
						<>
							<SegmentedControl
								size='xs'
								data={['In order', 'Shuffle']}
								value={playlist.radioShuffle ? 'Shuffle' : 'In order'}
								onChange={(v) =>
									updatePlaylist(playlist.id, { radioShuffle: v === 'Shuffle' }).catch(console.error)
								}
							/>
							<Text size='sm' c='dimmed'>
								{playlist.radioPath}
							</Text>
						</>
					)}
				</Group>
			)}
			<TrackList tracks={tracks} actions={actions} />
		</Stack>
	);
};
