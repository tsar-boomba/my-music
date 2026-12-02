import { Image, Loader } from '@mantine/core';
import { useState } from 'react';
import { TbMusic } from 'react-icons/tb';
import * as classes from './AlbumCover.css';
import { openSongDetailModal } from '../SongDetailModal/SongDetailModal';
import { assetUrl } from '../../api';
import { LibraryTrack } from '../../types/LibraryTrack';
import { LibraryAlbum } from '../../types/LibraryAlbum';

type Props = {
	/** Needed for the detail modal */
	track?: LibraryTrack;
	album?: LibraryAlbum;
	width?: string | number;
	height?: string | number;
	maxHeight?: string | number;
	maxWidth?: string | number;
	canOpenModal?: boolean;
	/** Cover size to load, see assetUrl */
	size?: number;
};

export const AlbumCover = ({
	track,
	album,
	width,
	height,
	maxWidth,
	maxHeight,
	canOpenModal,
	size = 300,
}: Props) => {
	const [imageLoaded, setImageLoaded] = useState(false);
	// A track's own art wins over its album's
	const coverId = track?.coverAssetId ?? album?.coverAssetId;
	const src = coverId != null ? assetUrl(coverId, size) : undefined;
	const styles = { width, height, maxHeight, maxWidth };

	return (
		<div
			className={classes.container}
			onClick={() => canOpenModal && track && openSongDetailModal({ track, album })}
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
					alt={album ? `${album.title} Album Cover` : 'Cover'}
					style={imageLoaded ? styles : { display: `none` }}
					className={classes.image}
					onLoadStart={() => setImageLoaded(false)}
					onLoad={() => setImageLoaded(true)}
				/>
			)}
		</div>
	);
};
