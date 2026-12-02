import { Image, Loader } from '@mantine/core';
import { useState } from 'react';
import { TbMusic } from 'react-icons/tb';
import * as classes from './AlbumCover.css';
import { openSongDetailModal } from '../SongDetailModal/SongDetailModal';
import { assetUrl } from '../../api';
import { LibraryTrack } from '../../types/LibraryTrack';
import { LibraryAlbum } from '../../types/LibraryAlbum';

type Props = {
	track: LibraryTrack;
	album?: LibraryAlbum;
	width?: string | number;
	height?: string | number;
	maxHeight?: string | number;
	maxWidth?: string | number;
	canOpenModal?: boolean;
};

export const AlbumCover = ({
	track,
	album,
	width,
	height,
	maxWidth,
	maxHeight,
	canOpenModal,
}: Props) => {
	const [imageLoaded, setImageLoaded] = useState(false);
	const src = album?.coverAssetId != null ? assetUrl(album.coverAssetId) : undefined;
	const styles = { width, height, maxHeight, maxWidth };

	return (
		<div
			className={classes.container}
			onClick={() => canOpenModal && openSongDetailModal({ track, album })}
			style={{ cursor: canOpenModal ? 'pointer' : undefined }}
		>
			{!src && (
				<div className={classes.noImage} style={styles}>
					<TbMusic size={32} />
				</div>
			)}
			{src && !imageLoaded && (
				<div className={classes.noImage} style={styles}>
					<Loader size='sm' />
				</div>
			)}
			{src && (
				<Image
					src={src}
					alt={`${album!.title} Album Cover`}
					style={imageLoaded ? styles : { display: `none` }}
					className={classes.image}
					onLoadStart={() => setImageLoaded(false)}
					onLoad={() => setImageLoaded(true)}
				/>
			)}
		</div>
	);
};
