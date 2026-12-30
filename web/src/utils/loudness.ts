import type { Gain } from '../player/bindings';
import { LibraryTrack } from '../types/LibraryTrack';

type Song = Pick<LibraryTrack, 'albumId' | 'loudnessLufs' | 'peakDbfs'>;
/** Songs albums are measured by, the library or what a link shares */
type Songs = { tracksArray: Song[] };

/** LUFS songs are brought to, where most streaming services play */
const TARGET = -14;

type Measured = { lufs: number; peak: number | null };

/** Most a quiet song is raised, past this it's mostly noise that gets louder */
const MAX_BOOST = 12;

/** dB to the target, but no further than the peak reaching full scale */
const toTarget = ({ lufs, peak }: Measured) =>
	Math.min(TARGET - lufs, peak != null ? -peak : Infinity, MAX_BOOST);

const measured = (track: Song): Measured | undefined =>
	track.loudnessLufs != null ? { lufs: track.loudnessLufs, peak: track.peakDbfs } : undefined;

/** Per set of songs, each album measured as one: its songs' loudness by energy, its loudest peak */
const albums = new WeakMap<Songs, Map<number, Measured>>();

const albumMeasured = (library: Songs, albumId: number): Measured | undefined => {
	let byAlbum = albums.get(library);
	if (!byAlbum) {
		const sums = new Map<number, { energy: number; count: number; peak: number | null }>();
		for (const track of library.tracksArray) {
			const m = track.albumId != null ? measured(track) : undefined;
			if (!m || track.albumId == null) continue;
			const sum = sums.get(track.albumId) ?? { energy: 0, count: 0, peak: null };
			sum.energy += 10 ** (m.lufs / 10);
			sum.count += 1;
			if (m.peak != null) sum.peak = Math.max(sum.peak ?? -Infinity, m.peak);
			sums.set(track.albumId, sum);
		}
		byAlbum = new Map(
			[...sums].map(([id, s]) => [id, { lufs: 10 * Math.log10(s.energy / s.count), peak: s.peak }]),
		);
		albums.set(library, byAlbum);
	}
	return byAlbum.get(albumId);
};

/** The song's leveling, once it's measured */
export const trackGain = (library: Songs, track: Song): Gain | undefined => {
	const own = measured(track);
	if (!own) return undefined;
	const album = track.albumId != null ? albumMeasured(library, track.albumId) : undefined;
	return { track: toTarget(own), album: album ? toTarget(album) : toTarget(own) };
};
