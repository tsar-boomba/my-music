import { Button, Center, Group, Loader, Paper, Stack, Text, TextInput, UnstyledButton } from '@mantine/core';
import { closeAllModals, openModal } from '@mantine/modals';
import { useState } from 'react';
import { addToPlaylist, createPlaylist, usePlaylists } from '../../utils/playlists';

const AddToPlaylistModal = ({ trackIds }: { trackIds: number[] }) => {
	const { data: playlists, error } = usePlaylists();
	const [name, setName] = useState('');
	const [saving, setSaving] = useState(false);
	const [failed, setFailed] = useState('');

	const run = async (action: () => Promise<unknown>) => {
		setSaving(true);
		setFailed('');
		try {
			await action();
			closeAllModals();
		} catch (e) {
			console.error(e);
			setFailed(String(e));
		} finally {
			setSaving(false);
		}
	};

	if (error) {
		return error.toString();
	}

	if (!playlists) {
		return (
			<Center>
				<Loader />
			</Center>
		);
	}

	return (
		<Stack gap='xs'>
			{!!trackIds.length && playlists.map((playlist) => (
				<UnstyledButton
					key={playlist.id}
					disabled={saving}
					onClick={() => run(() => addToPlaylist(playlist.id, trackIds))}
				>
					<Paper withBorder p='sm'>
						<Group justify='space-between' wrap='nowrap'>
							<Text>{playlist.name}</Text>
							<Text c='dimmed'>{playlist.trackIds.length} songs</Text>
						</Group>
					</Paper>
				</UnstyledButton>
			))}
			<Group align='end' wrap='nowrap'>
				<TextInput
					flex={1}
					label='New playlist'
					value={name}
					onChange={(e) => setName(e.target.value)}
				/>
				<Button
					loading={saving}
					disabled={!name.trim()}
					onClick={() => run(() => createPlaylist({ name, trackIds }))}
				>
					Create
				</Button>
			</Group>
			{failed && <Text c='red'>{failed}</Text>}
		</Stack>
	);
};

/** With no songs it only makes a playlist */
export const openAddToPlaylist = (trackIds: number[]) =>
	openModal({ title: trackIds.length ? 'Add to Playlist' : 'New Playlist', children: <AddToPlaylistModal trackIds={trackIds} /> });
