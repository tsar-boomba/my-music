import { Button, Group, NumberInput, Stack, TagsInput, Text, TextInput } from '@mantine/core';
import { closeAllModals, openModal } from '@mantine/modals';
import { useState } from 'react';
import { useNavigate } from 'react-router';
import { apiSend } from '../../api';
import { AlbumPatch } from '../../types/AlbumPatch';
import { LibraryAlbum } from '../../types/LibraryAlbum';
import { useLibrary } from '../../utils/maps';

const EditAlbumModal = ({ album }: { album: LibraryAlbum }) => {
	const { library, mutate } = useLibrary();
	const [title, setTitle] = useState(album.title);
	const [year, setYear] = useState<number | null>(album.year);
	const [artists, setArtists] = useState(
		album.artistIds.flatMap((id) => library?.artists.get(id)?.name ?? []),
	);
	const [saving, setSaving] = useState(false);
	const [error, setError] = useState('');
	const [confirming, setConfirming] = useState(false);
	const navigate = useNavigate();

	const save = async () => {
		const body: AlbumPatch = { title: title.trim(), year, artists };
		setSaving(true);
		setError('');
		try {
			await apiSend(`/albums/${album.id}`, 'PATCH', body);
			await mutate();
			closeAllModals();
		} catch (e) {
			console.error(e);
			setError(String(e));
		} finally {
			setSaving(false);
		}
	};

	const remove = async () => {
		setSaving(true);
		setError('');
		try {
			await apiSend(`/albums/${album.id}`, 'DELETE');
			await mutate();
			closeAllModals();
			navigate('/albums');
		} catch (e) {
			console.error(e);
			setError(String(e));
			setSaving(false);
		}
	};

	return (
		<Stack gap='xs'>
			<TextInput label='Title' value={title} onChange={(e) => setTitle(e.target.value)} />
			<NumberInput
				label='Year'
				hideControls
				value={year ?? ''}
				onChange={(v) => setYear(typeof v === 'number' ? v : null)}
			/>
			<TagsInput
				label='Album Artists'
				data={[...(library?.artists.values() ?? [])].map((a) => a.name)}
				value={artists}
				onChange={setArtists}
			/>
			{error && <Text c='red'>{error}</Text>}
			{confirming && <Text size='sm'>Its songs stay in the library without an album.</Text>}
			<Group justify='center'>
				<Button color='red' variant='light' loading={saving} onClick={confirming ? remove : () => setConfirming(true)}>
					{confirming ? 'Confirm Delete' : 'Delete'}
				</Button>
				<Button variant='default' disabled={saving} onClick={() => closeAllModals()}>
					Cancel
				</Button>
				<Button loading={saving} disabled={!title.trim()} onClick={save}>
					Save
				</Button>
			</Group>
		</Stack>
	);
};

export const openEditAlbumModal = (album: LibraryAlbum) =>
	openModal({ title: 'Edit Album', children: <EditAlbumModal album={album} /> });
