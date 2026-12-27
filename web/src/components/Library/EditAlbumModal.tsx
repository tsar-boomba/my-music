import { Button, Checkbox, FileButton, Group, NumberInput, Stack, TagsInput, Text, TextInput } from '@mantine/core';
import { closeAllModals, openModal } from '@mantine/modals';
import { useState } from 'react';
import { useNavigate } from 'react-router';
import { apiSend, uploadAlbumCover } from '../../api';
import { AlbumPatch } from '../../types/AlbumPatch';
import { LibraryAlbum } from '../../types/LibraryAlbum';
import { useLibrary } from '../../utils/maps';
import { resolveTags } from '../../utils/tags';
import { TagNamesInput } from '../TagInputs';

const EditAlbumModal = ({ album }: { album: LibraryAlbum }) => {
	const { library, mutate } = useLibrary();
	const [title, setTitle] = useState(album.title);
	const [year, setYear] = useState<number | null>(album.year);
	const [artists, setArtists] = useState(
		album.artistIds.flatMap((id) => library?.artists.get(id)?.name ?? []),
	);
	// Tags every song has can be edited, ones only some have are left alone
	const tracks = library?.tracksArray.filter((t) => t.albumId === album.id) ?? [];
	const tagName = (id: number) => library?.tags.get(id)?.name;
	const sharedIds = tracks.length
		? tracks[0].tagIds.filter((id) => tracks.every((t) => t.tagIds.includes(id)))
		: [];
	const someNames = [...new Set(tracks.flatMap((t) => t.tagIds))]
		.filter((id) => !sharedIds.includes(id))
		.flatMap((id) => tagName(id) ?? []);
	const [tags, setTags] = useState(() => sharedIds.flatMap((id) => tagName(id) ?? []));
	const [saving, setSaving] = useState(false);
	const [error, setError] = useState('');
	const [confirming, setConfirming] = useState(false);
	const [withSongs, setWithSongs] = useState(false);
	const [cover, setCover] = useState('');
	const navigate = useNavigate();

	const findCover = async () => {
		setSaving(true);
		setError('');
		setCover('');
		try {
			const found = await apiSend<boolean>(`/albums/${album.id}/find-cover`, 'POST');
			setCover(found ? 'Found the cover in its songs.' : 'None of its songs have art.');
			if (found) await mutate();
		} catch (e) {
			console.error(e);
			setError(String(e));
		} finally {
			setSaving(false);
		}
	};

	const chooseCover = async (file: File | null) => {
		if (!file) return;
		setSaving(true);
		setError('');
		setCover('');
		try {
			await uploadAlbumCover(album.id, file);
			setCover('Cover changed.');
			await mutate();
		} catch (e) {
			console.error(e);
			setError(String(e));
		} finally {
			setSaving(false);
		}
	};

	const save = async () => {
		setSaving(true);
		setError('');
		try {
			const ids = await resolveTags(tags, library?.tagsArray ?? []);
			const tagIds = tags.map((name) => ids.get(name.toLowerCase())!);
			const body: AlbumPatch = {
				title: title.trim(),
				year,
				artists,
				addTagIds: tagIds.filter((id) => !sharedIds.includes(id)),
				removeTagIds: sharedIds.filter((id) => !tagIds.includes(id)),
			};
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
			await apiSend(`/albums/${album.id}${withSongs ? '?tracks=true' : ''}`, 'DELETE');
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
				splitChars={[]}
				label='Album Artists'
				data={[...(library?.artists.values() ?? [])].map((a) => a.name)}
				value={artists}
				onChange={setArtists}
			/>
			<TagNamesInput
				label='Tags'
				description={
					tracks.length
						? `On all ${tracks.length} songs${someNames.length ? `, some also have ${someNames.join(', ')}` : ''}`
						: 'No songs to tag'
				}
				disabled={!tracks.length}
				value={tags}
				onChange={setTags}
			/>
			<Group gap='xs'>
				<Button variant='light' color='gray' size='xs' loading={saving} onClick={findCover}>
					Find Cover
				</Button>
				<FileButton onChange={chooseCover} accept='image/jpeg,image/png,image/webp'>
					{(props) => (
						<Button {...props} variant='light' color='gray' size='xs' loading={saving}>
							Upload Cover
						</Button>
					)}
				</FileButton>
				{cover && <Text size='sm'>{cover}</Text>}
			</Group>
			{error && <Text c='red'>{error}</Text>}
			{confirming &&
				(tracks.length ? (
					<Checkbox
						label={`Also delete its ${tracks.length === 1 ? 'song' : `${tracks.length} songs`} and their files`}
						description={withSongs ? "This can't be undone" : 'Otherwise they stay in the library without an album'}
						color='red'
						checked={withSongs}
						onChange={(e) => setWithSongs(e.currentTarget.checked)}
					/>
				) : (
					<Text size='sm'>It has no songs.</Text>
				))}
			<Group justify='center'>
				<Button color='red' variant='light' loading={saving} onClick={confirming ? remove : () => setConfirming(true)}>
					{confirming ? 'Confirm Delete' : 'Delete'}
				</Button>
				<Button variant='light' color='gray' disabled={saving} onClick={() => closeAllModals()}>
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
