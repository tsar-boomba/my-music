import { Group, Loader, MultiSelect, Stack, Text } from '@mantine/core';
import { useState } from 'react';
import { apiSend } from '../../api';
import { TrackPatch } from '../../types/TrackPatch';
import { useLibrary } from '../../utils/maps';
import { plainTag, Tag } from '../Tag';
import { closeAllModals, openModal } from '@mantine/modals';
import { useNavigate } from 'react-router';
import { AlbumCover } from '../Playback/AlbumCover';
import { LibraryTrack } from '../../types/LibraryTrack';
import { LibraryAlbum } from '../../types/LibraryAlbum';

type Props = {
	track: LibraryTrack;
	album?: LibraryAlbum;
};

export const SongDetailModal = ({ track, album }: Props) => {
	const { library, mutate } = useLibrary();
	const navigate = useNavigate();
	const goTo = (path: string) => () => {
		closeAllModals();
		navigate(path);
	};
	// The prop is a snapshot, edits show up in the library
	const live = library?.tracks.get(track.id) ?? track;
	const [saving, setSaving] = useState(false);

	const setTags = async (ids: string[]) => {
		const body: TrackPatch = { tagIds: ids.map(Number) };
		setSaving(true);
		try {
			await apiSend(`/tracks/${track.id}`, 'PATCH', body);
			await mutate();
		} catch (e) {
			console.error(e);
		} finally {
			setSaving(false);
		}
	};

	return (
		<Stack align='center'>
			{album && <AlbumCover track={track} album={album} size={700} width={'100%'} height={'fit-content'} maxWidth={260} maxHeight={260} />}
			<Text size='xl' fw={600}>{track.title}</Text>
			<Group gap='xs' w='100%' style={{ alignSelf: 'flex-start' }}>
				{library ? (
					<>
						{album && <Tag tag={plainTag(album.title)} onClick={goTo(`/albums/${album.id}`)} />}
						{track.artistIds.map((id) => {
							const artist = library.artists.get(id);
							return artist ? (
								<Tag key={`artist-${id}`} tag={plainTag(artist.name)} onClick={goTo(`/artists/${id}`)} />
							) : null;
						})}
						{live.tagIds.map((id) => {
							const tag = library.tags.get(id);
							return tag ? <Tag key={`tag-${id}`} tag={tag} /> : null;
						})}
					</>
				) : (
					<Loader size='md' />
				)}
			</Group>
			{library && library.tagsArray.length > 0 && (
				<MultiSelect
					w='100%'
					label='Tags'
					placeholder='Add tags'
					searchable
					disabled={saving}
					data={library.tagsArray.map((tag) => ({ value: String(tag.id), label: tag.name }))}
					value={live.tagIds.map(String)}
					onChange={setTags}
				/>
			)}
		</Stack>
	);
};

export const openSongDetailModal = (props: Props) => openModal({
	children: <SongDetailModal {...props} />,
	withCloseButton: false,
	styles: {
		content: {
			overflow: 'hidden'
		}
	}
});
