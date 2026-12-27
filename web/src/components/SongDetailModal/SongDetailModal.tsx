import {
	Autocomplete,
	Button,
	Group,
	Loader,
	NumberInput,
	Stack,
	TagsInput,
	Text,
	TextInput,
} from '@mantine/core';
import { useRef, useState } from 'react';
import { apiSend } from '../../api';
import { TrackPatch } from '../../types/TrackPatch';
import { useLibrary } from '../../utils/maps';
import { useAuth } from '../../utils/useAuth';
import { plainTag, Tag } from '../Tag';
import { TagIdsSelect } from '../TagInputs';
import { closeAllModals, openModal } from '@mantine/modals';
import { useNavigate } from 'react-router';
import { AlbumCover } from '../Playback/AlbumCover';
import { LibraryTrack } from '../../types/LibraryTrack';
import { LibraryAlbum } from '../../types/LibraryAlbum';
import { renditionDetails } from '../../utils/rendition';

type Props = {
	track: LibraryTrack;
	album?: LibraryAlbum;
};

export const SongDetailModal = ({ track, album: albumProp }: Props) => {
	const { library, mutate } = useLibrary();
	const { user } = useAuth({ allowAnon: true });
	const navigate = useNavigate();
	const goTo = (path: string) => () => {
		closeAllModals();
		navigate(path);
	};
	// The props are snapshots, edits show up in the library
	const live = library?.tracks.get(track.id) ?? track;
	const album = live.albumId != null ? (library?.albums.get(live.albumId) ?? albumProp) : undefined;
	const [saving, setSaving] = useState(false);
	const [editing, setEditing] = useState(false);
	const [error, setError] = useState('');

	const patch = async (body: TrackPatch) => {
		setSaving(true);
		setError('');
		try {
			await apiSend(`/tracks/${track.id}`, 'PATCH', body);
			await mutate();
			return true;
		} catch (e) {
			console.error(e);
			setError(String(e));
			return false;
		} finally {
			setSaving(false);
		}
	};

	/** Picked but not saved yet, so the next tag doesn't wait for the last */
	const [pickedTags, setPickedTags] = useState<number[] | null>(null);
	const unsent = useRef<number[] | null>(null);
	const sending = useRef(false);
	const tagIds = pickedTags ?? live.tagIds;
	const saveTags = async (ids: number[]) => {
		setPickedTags(ids);
		unsent.current = ids;
		if (sending.current) return;
		sending.current = true;
		setError('');
		try {
			while (unsent.current) {
				const tagIds = unsent.current;
				unsent.current = null;
				await apiSend(`/tracks/${track.id}`, 'PATCH', { tagIds });
				if (!unsent.current) await mutate();
			}
		} catch (e) {
			console.error(e);
			unsent.current = null;
			// An earlier one may have been saved
			mutate();
			setError(String(e));
		} finally {
			sending.current = false;
			setPickedTags(null);
		}
	};

	return (
		<Stack align='center'>
			{(album || live.coverAssetId != null) && (
				<AlbumCover
					track={live}
					album={album}
					size={700}
					w={260}
				/>
			)}
			{!editing && (
				<Text size='xl' fw={600}>
					{live.title}
				</Text>
			)}
			{!editing && (
				<Group gap='xs' w='100%' style={{ alignSelf: 'flex-start' }}>
					{library ? (
						<>
							{album && <Tag tag={plainTag(album.title)} onClick={goTo(`/albums/${album.id}`)} />}
							{live.artistIds.map((id) => {
								const artist = library.artists.get(id);
								return artist ? (
									<Tag key={`artist-${id}`} tag={plainTag(artist.name)} onClick={goTo(`/artists/${id}`)} />
								) : null;
							})}
							{tagIds.map((id) => {
								const tag = library.tags.get(id);
								return tag ? <Tag key={`tag-${id}`} tag={tag} onClick={goTo(`/tags/${id}`)} /> : null;
							})}
						</>
					) : (
						<Loader size='md' />
					)}
				</Group>
			)}
			{!editing && (
				<Stack gap={2} w='100%'>
					{[...live.renditions]
						.sort((a, b) => Number(b.kind === 'original') - Number(a.kind === 'original'))
						.map((rendition) => (
							<Text key={rendition.assetId} size='sm' c='dimmed'>
								{rendition.kind === 'original' ? 'Original' : 'Opus'}: {renditionDetails(rendition)}
							</Text>
						))}
				</Stack>
			)}
			{editing && library && (
				<EditForm
					track={live}
					album={album}
					saving={saving}
					onCancel={() => setEditing(false)}
					onSave={async (body) => {
						if (await patch(body)) setEditing(false);
					}}
				/>
			)}
			{user?.admin && library && library.tagsArray.length > 0 && (
				<TagIdsSelect
					w='100%'
					label='Tags'
					placeholder='Add tags'
					searchable
					disabled={saving}
					value={tagIds.map(String)}
					onChange={(ids) => saveTags(ids.map(Number))}
				/>
			)}
			{error && <Text c='red'>{error}</Text>}
			{user?.admin && !editing && (
				<Button variant='light' color='gray' onClick={() => setEditing(true)}>
					Edit
				</Button>
			)}
		</Stack>
	);
};

const EditForm = ({
	track,
	album,
	saving,
	onCancel,
	onSave,
}: {
	track: LibraryTrack;
	album?: LibraryAlbum;
	saving: boolean;
	onCancel: () => void;
	onSave: (body: TrackPatch) => void;
}) => {
	const { library } = useLibrary();
	const [title, setTitle] = useState(track.title);
	const [trackNo, setTrackNo] = useState<number | null>(track.trackNo);
	const [discNo, setDiscNo] = useState<number | null>(track.discNo);
	const [albumTitle, setAlbumTitle] = useState(album?.title ?? '');
	const [artists, setArtists] = useState(
		track.artistIds.flatMap((id) => library?.artists.get(id)?.name ?? []),
	);
	const num = (v: string | number) => (typeof v === 'number' ? v : null);

	return (
		<Stack w='100%' gap='xs'>
			<TextInput label='Title' value={title} onChange={(e) => setTitle(e.target.value)} />
			<Group grow>
				<NumberInput label='Track' min={1} hideControls value={trackNo ?? ''} onChange={(v) => setTrackNo(num(v))} />
				<NumberInput label='Disc' min={1} hideControls value={discNo ?? ''} onChange={(v) => setDiscNo(num(v))} />
			</Group>
			<Autocomplete
				label='Album'
				placeholder='None'
				data={[...new Set([...(library?.albums.values() ?? [])].map((a) => a.title))]}
				value={albumTitle}
				onChange={setAlbumTitle}
			/>
			<TagsInput
				splitChars={[]}
				label='Artists'
				data={[...(library?.artists.values() ?? [])].map((a) => a.name)}
				value={artists}
				onChange={setArtists}
			/>
			<Group justify='center'>
				<Button variant='light' color='gray' disabled={saving} onClick={onCancel}>
					Cancel
				</Button>
				<Button
					loading={saving}
					disabled={!title.trim()}
					onClick={() =>
						onSave({
							title: title.trim(),
							trackNo,
							discNo,
							// Unchanged isn't sent, another album may have the same title
							album: albumTitle.trim() === (album?.title ?? '') ? undefined : albumTitle.trim() || null,
							artists,
						})
					}
				>
					Save
				</Button>
			</Group>
		</Stack>
	);
};

export const openSongDetailModal = (props: Props) => openModal({
	children: <SongDetailModal {...props} />,
	withCloseButton: false,
	// Focusing the tag input would open the keyboard on phones
	trapFocus: false,
	// Still scrolls when it's taller than the screen
	styles: { content: { overflowX: 'hidden' } },
});
