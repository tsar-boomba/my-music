import { ActionIcon, Autocomplete, Button, Group, Menu, MultiSelect, NumberInput, Stack, TagsInput, Text } from '@mantine/core';
import { closeAllModals, modals, openModal } from '@mantine/modals';
import { notifications } from '@mantine/notifications';
import { ReactNode, useState } from 'react';
import { TbDots, TbEdit, TbPlaylist, TbPlaylistAdd, TbTrash, TbX } from 'react-icons/tb';
import { apiSend } from '../../api';
import { LibraryTrack } from '../../types/LibraryTrack';
import { TrackPatch } from '../../types/TrackPatch';
import { useLibrary } from '../../utils/maps';
import { refreshPlaylists } from '../../utils/playlists';
import { resolveTags } from '../../utils/tags';
import { useAuth } from '../../utils/useAuth';
import { usePlayback } from '../Playback';
import { openAddToPlaylist } from '../Playlists/AddToPlaylistModal';
import { TagIdsSelect, TagNamesInput } from '../TagInputs';
import type { ListActions } from './TrackList';
import * as classes from './Library.css';

/** One at a time, says how far it got if one fails */
const eachTrack = async (tracks: LibraryTrack[], run: (track: LibraryTrack) => Promise<unknown>) => {
	let done = 0;
	try {
		for (const track of tracks) {
			await run(track);
			done++;
		}
	} catch (e) {
		throw new Error(`Done ${done} of ${tracks.length}: ${e}`);
	}
};

/** Above the list while picking songs, with what can be done to them */
export const SelectionBar = ({
	tracks,
	selected,
	setSelected,
	actions,
}: {
	tracks: LibraryTrack[];
	selected: Set<number>;
	setSelected: (selected: Set<number> | null) => void;
	actions?: ListActions;
}) => {
	const { mutate } = useLibrary();
	const { user } = useAuth({ allowAnon: true });
	const { addToQueue } = usePlayback();
	// Once each, in list order, only those still shown
	const chosen = [...new Map(tracks.filter((t) => selected.has(t.id)).map((t) => [t.id, t])).values()];
	const all = tracks.every((t) => selected.has(t.id));
	const done = () => setSelected(null);
	const songs = `${chosen.length} song${chosen.length === 1 ? '' : 's'}`;

	const confirmDelete = () =>
		modals.openConfirmModal({
			title: `Delete ${songs}`,
			centered: true,
			children: <Text size='sm'>Are you sure you want to delete these songs?</Text>,
			labels: { confirm: 'Delete', cancel: 'Cancel' },
			confirmProps: { color: 'red' },
			onConfirm: async () => {
				try {
					await eachTrack(chosen, (track) => apiSend(`/tracks/${track.id}`, 'DELETE'));
					done();
				} catch (e) {
					console.error(e);
					notifications.show({ color: 'red', message: String(e) });
				}
				await Promise.all([mutate(), refreshPlaylists()]);
			},
		});

	const item = (icon: ReactNode, label: string, onClick: () => void, color?: string) => (
		<Menu.Item leftSection={icon} c={color} onClick={onClick}>
			{label}
		</Menu.Item>
	);

	return (
		<div className={classes.selectionBar}>
			<ActionIcon size='lg' aria-label='Done' onClick={done}>
				<TbX size={20} />
			</ActionIcon>
			<Text fw={600} flex={1}>
				{chosen.length} selected
			</Text>
			<Button size='compact-sm' variant='subtle' onClick={() => setSelected(new Set(all ? [] : tracks.map((t) => t.id)))}>
				{all ? 'None' : 'All'}
			</Button>
			<Menu position='bottom-end'>
				<Menu.Target>
					<ActionIcon size='lg' aria-label='Actions' disabled={!chosen.length}>
						<TbDots size={18} />
					</ActionIcon>
				</Menu.Target>
				<Menu.Dropdown>
					{item(<TbPlaylist />, 'Add to Queue', () => {
						addToQueue(chosen.map((t) => ({ id: t.id, title: t.title })));
						notifications.show({ message: `Added ${songs} to queue`, autoClose: 2000 });
						done();
					})}
					{item(<TbPlaylistAdd />, 'Add to Playlist', () => openAddToPlaylist(chosen.map((t) => t.id), done))}
					{actions &&
						item(<TbX />, 'Remove from Playlist', () => {
							actions.remove(tracks.flatMap((t, i) => (selected.has(t.id) ? [i] : [])));
							done();
						})}
					{user?.admin && item(<TbEdit />, 'Edit', () => openBatchEdit(chosen, done))}
					{user?.admin && item(<TbTrash />, 'Delete', confirmDelete, 'red')}
				</Menu.Dropdown>
			</Menu>
		</div>
	);
};

/** Only what's filled in changes, the rest is left as each song has it */
const BatchEdit = ({ tracks, onDone }: { tracks: LibraryTrack[]; onDone: () => void }) => {
	const { library, mutate } = useLibrary();
	const [discNo, setDiscNo] = useState<number | null>(null);
	const [album, setAlbum] = useState('');
	const [addArtists, setAddArtists] = useState<string[]>([]);
	const [removeArtists, setRemoveArtists] = useState<string[]>([]);
	const [addTags, setAddTags] = useState<string[]>([]);
	const [removeTags, setRemoveTags] = useState<string[]>([]);
	const [saving, setSaving] = useState(false);
	const [error, setError] = useState('');
	if (!library) return null;

	// Only the artists these songs have can come off
	const theirArtists = [...new Set(tracks.flatMap((t) => t.artistIds))].flatMap((id) => {
		const artist = library.artists.get(id);
		return artist ? [{ value: String(id), label: artist.name }] : [];
	});
	const changed =
		discNo != null || !!album.trim() || !!addArtists.length || !!removeArtists.length || !!addTags.length || !!removeTags.length;

	const save = async () => {
		setSaving(true);
		setError('');
		try {
			const tagIds = await resolveTags(addTags, library.tagsArray);
			const added = addTags.flatMap((name) => tagIds.get(name.toLowerCase()) ?? []);
			const removed = new Set(removeTags.map(Number));
			const offArtists = new Set(removeArtists.map(Number));
			await eachTrack(tracks, (track) => {
				const patch: TrackPatch = {};
				if (discNo != null) patch.discNo = discNo;
				if (album.trim()) patch.album = album.trim();
				if (addArtists.length || offArtists.size) {
					const names = track.artistIds
						.filter((id) => !offArtists.has(id))
						.flatMap((id) => library.artists.get(id)?.name ?? []);
					const have = new Set(names.map((n) => n.toLowerCase()));
					patch.artists = [...names, ...addArtists.filter((n) => !have.has(n.toLowerCase()))];
				}
				if (added.length || removed.size) {
					patch.tagIds = [...new Set([...track.tagIds.filter((id) => !removed.has(id)), ...added])];
				}
				return apiSend(`/tracks/${track.id}`, 'PATCH', patch);
			});
			closeAllModals();
			onDone();
		} catch (e) {
			console.error(e);
			setError(String(e));
		} finally {
			await mutate();
			setSaving(false);
		}
	};

	return (
		<Stack gap='xs'>
			<Group grow>
				<NumberInput
					label='Disc'
					placeholder='Unchanged'
					min={1}
					hideControls
					value={discNo ?? ''}
					onChange={(v) => setDiscNo(typeof v === 'number' ? v : null)}
				/>
				<Autocomplete
					label='Album'
					placeholder='Unchanged'
					data={[...new Set([...library.albums.values()].map((a) => a.title))]}
					value={album}
					onChange={setAlbum}
				/>
			</Group>
			<TagsInput
				splitChars={[]}
				label='Add artists'
				data={[...library.artists.values()].map((a) => a.name)}
				value={addArtists}
				onChange={setAddArtists}
			/>
			{!!theirArtists.length && (
				<MultiSelect label='Remove artists' data={theirArtists} value={removeArtists} onChange={setRemoveArtists} />
			)}
			<TagNamesInput label='Add tags' value={addTags} onChange={setAddTags} />
			{!!library.tagsArray.length && <TagIdsSelect label='Remove tags' value={removeTags} onChange={setRemoveTags} />}
			{error && <Text c='red'>{error}</Text>}
			<Group justify='center'>
				<Button variant='light' color='gray' disabled={saving} onClick={() => closeAllModals()}>
					Cancel
				</Button>
				<Button loading={saving} disabled={!changed} onClick={save}>
					Save
				</Button>
			</Group>
		</Stack>
	);
};

const openBatchEdit = (tracks: LibraryTrack[], onDone: () => void) =>
	openModal({
		title: `Edit ${tracks.length} song${tracks.length === 1 ? '' : 's'}`,
		children: <BatchEdit tracks={tracks} onDone={onDone} />,
		// Focusing an input would open the keyboard on phones
		trapFocus: false,
	});
