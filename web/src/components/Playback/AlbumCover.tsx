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
	/** Shown width, the height follows the cover. Fills its box by default */
	w?: number | string;
	canOpenModal?: boolean;
	/** Cover size to load, see assetUrl */
	size?: number;
	radius?: string;
};

export const AlbumCover = ({ track, album, w, canOpenModal, size = 300, radius }: Props) => {
	// A track's own art wins over its album's
	const coverId = track?.coverAssetId ?? album?.coverAssetId;
	const src = coverId != null ? assetUrl(coverId, size) : undefined;
	const [loaded, setLoaded] = useState<string>();

	return (
		<div
			className={classes.cover}
			data-loaded={(src && loaded === src) || undefined}
			style={{
				width: w ?? '100%',
				borderRadius: radius && `var(--mantine-radius-${radius})`,
				cursor: canOpenModal ? 'pointer' : undefined,
			}}
			onClick={() => canOpenModal && track && openSongDetailModal({ track, album })}
		>
			{loaded !== src && <TbMusic className={classes.placeholder} />}
			{src && (
				<img
					src={src}
					alt={album ? `${album.title} cover` : 'Cover'}
					loading='lazy'
					className={classes.image}
					data-loaded={loaded === src || undefined}
					onLoad={() => setLoaded(src)}
				/>
			)}
		</div>
	);
};
