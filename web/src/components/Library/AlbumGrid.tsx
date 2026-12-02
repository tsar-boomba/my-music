import { Group, Stack, Text } from '@mantine/core';
import { Link } from 'react-router';
import { AlbumCover } from '../Playback/AlbumCover';
import { LibraryAlbum } from '../../types/LibraryAlbum';

export const AlbumGrid = ({ albums }: { albums: LibraryAlbum[] }) => (
	<Group align='start' gap='md'>
		{albums.map((album) => (
			<Link key={album.id} to={`/albums/${album.id}`} style={{ color: 'inherit', textDecoration: 'none' }}>
				<Stack gap={4} w={150}>
					<AlbumCover album={album} width={150} height={150} />
					<Text size='sm' lineClamp={2}>
						{album.title}
					</Text>
				</Stack>
			</Link>
		))}
	</Group>
);
