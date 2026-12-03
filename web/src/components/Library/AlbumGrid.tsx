import { Stack, Text } from '@mantine/core';
import { Link } from 'react-router';
import { AlbumCover } from '../Playback/AlbumCover';
import { LibraryAlbum } from '../../types/LibraryAlbum';
import * as classes from './Library.css';

export const AlbumGrid = ({
	albums,
	subtitle,
}: {
	albums: LibraryAlbum[];
	subtitle?: (album: LibraryAlbum) => string;
}) => (
	<div className={classes.grid}>
		{albums.map((album) => (
			<Link key={album.id} to={`/albums/${album.id}`} className={classes.shelfItem}>
				<Stack gap={6}>
					<AlbumCover album={album} />
					<div>
						<Text size='sm' fw={600} truncate>
							{album.title}
						</Text>
						{subtitle && (
							<Text size='xs' c='dimmed' truncate>
								{subtitle(album)}
							</Text>
						)}
					</div>
				</Stack>
			</Link>
		))}
	</div>
);
