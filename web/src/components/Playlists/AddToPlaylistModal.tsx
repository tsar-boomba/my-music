import { Button, Center, Group, Loader, Stack, Text, TextInput, UnstyledButton } from '@mantine/core';
import * as classes from '../Library/Library.css';
import { closeAllModals, openModal } from '@mantine/modals';
import { useState } from 'react';
import { addToPlaylist, createPlaylist, usePlaylists } from '../../utils/playlists';
import { LoadError } from '../LoadError';

const AddToPlaylistModal = ({ trackIds, onDone }: { trackIds: number[]; onDone?: () => void }) => {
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
			onDone?.();
		} catch (e) {
			console.error(e);
			setFailed(String(e));
		} finally {
			setSaving(false);
		}
	};

	if (error) {
		return <LoadError error={error} />;
	}

	if (!playlists) {
		return (
			<Center>
				<Loader />
			</Center>
		);
	}

	return (
		<Stack gap={4}>
			{!!trackIds.length && playlists.map((playlist) => (
				<UnstyledButton
					key={playlist.id}
					disabled={saving}
					className={classes.row}
					onClick={() => run(() => addToPlaylist(playlist.id, trackIds))}
				>
					<Text flex={1} truncate>
						{playlist.name}
					</Text>
					<Text size='sm' c='dimmed'>
						{playlist.trackIds.length} songs
					</Text>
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
export const openAddToPlaylist = (trackIds: number[], onDone?: () => void) =>
	openModal({
		title: trackIds.length ? 'Add to Playlist' : 'New Playlist',
		children: <AddToPlaylistModal trackIds={trackIds} onDone={onDone} />,
	});
