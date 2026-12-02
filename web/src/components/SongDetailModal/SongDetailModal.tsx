import { Group, Loader, Stack, Text } from '@mantine/core';
import { useLibrary } from '../../utils/maps';
import { plainTag, Tag } from '../Tag';
import { openModal } from '@mantine/modals';
import { AlbumCover } from '../Playback/AlbumCover';
import { LibraryTrack } from '../../types/LibraryTrack';
import { LibraryAlbum } from '../../types/LibraryAlbum';

type Props = {
	track: LibraryTrack;
	album?: LibraryAlbum;
};

export const SongDetailModal = ({ track, album }: Props) => {
	const { library } = useLibrary();

	return (
		<Stack align='center'>
			{album && <AlbumCover track={track} album={album} width={'100%'} height={'fit-content'} maxWidth={260} maxHeight={260} />}
			<Text size='xl' fw={600}>{track.title}</Text>
			<Group gap='xs' w='100%' style={{ alignSelf: 'flex-start' }}>
				{library ? (
					<>
						{album && <Tag tag={plainTag(album.title)} />}
						{track.artistIds.map((id) => {
							const artist = library.artists.get(id);
							return artist ? <Tag key={`artist-${id}`} tag={plainTag(artist.name)} /> : null;
						})}
						{track.tagIds.map((id) => {
							const tag = library.tags.get(id);
							return tag ? <Tag key={`tag-${id}`} tag={tag} /> : null;
						})}
					</>
				) : (
					<Loader size='md' />
				)}
			</Group>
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
