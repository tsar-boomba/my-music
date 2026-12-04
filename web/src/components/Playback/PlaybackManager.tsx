import { createContext, ReactNode, RefObject, useContext, useEffect, useRef, useSyncExternalStore } from 'react';
import { Playback } from './Playback';
import { useInterval, useLocalStorage } from '@mantine/hooks';
import { LibraryMaps, artistNames, useLibrary } from '../../utils/maps';
import { player, usePlayerSnapshot } from '../../player';
import type { QueueItem } from '../../player/bindings';
import { assetUrl, streamUrl } from '../../api';
import { recordPlay } from '../../utils/playlists';
import { usePreferOriginal } from '../../utils/usePreferOriginal';
import { IN_APP, NATIVE_API } from '../../inApp';

// Kept small since the whole session lives in localStorage
export type SessionTrack = { id: number; title: string };

export type SessionInit = {
	songs: SessionTrack[];
	start: number;
};

export type PlayingManagerContext = {
	startSession: (session: SessionInit) => void;
	playing: SessionTrack | null;
};

const SONGS_KEY = 'session.songs';
const INDEX_KEY = 'session.playing';
const POSITION_KEY = 'player.secondsPlayed';
const VOLUME_KEY = 'playback.volume';

const playbackContext = createContext<{
	playing: () => SessionTrack | null;
	startSession: (session: SessionInit) => void;
}>({
	playing: () => null,
	startSession: (_) => console.log('default setPlaying unreachable'),
});

export const usePlayback = () => useContext(playbackContext);

/** Only changes with the song, not every position update */
export const usePlayingTrackId = (): number | undefined => {
	const index = useSyncExternalStore(player.subscribe, () => player.getSnapshot().index);
	const [songs] = useLocalStorage<SessionTrack[]>({
		key: SONGS_KEY,
		defaultValue: [],
		serialize: JSON.stringify,
		deserialize: (v) => JSON.parse(v ?? '[]'),
	});
	return index != null ? songs[index]?.id : undefined;
};

export const PlaybackManagerProvider = ({
	children,
	ref,
}: {
	children: ReactNode;
	ref: RefObject<PlayingManagerContext>;
}) => {
	return (
		<playbackContext.Provider
			value={{
				playing: () => ref.current.playing,
				startSession: (session: SessionInit) => ref.current.startSession(session),
			}}
		>
			{children}
		</playbackContext.Provider>
	);
};

/** What the player needs for a song, including what the OS shows */
const queueItem = (library: LibraryMaps, song: SessionTrack): QueueItem => {
	const track = library.tracks.get(song.id);
	if (!track) {
		// Deleted since, the player says it can't play it
		return { trackId: song.id, title: song.title, artist: '', album: '', sources: {} };
	}
	const album = track.albumId != null ? library.albums.get(track.albumId) : undefined;
	const cover = track.coverAssetId ?? album?.coverAssetId;
	const has = (kind: string) => track.renditions.some((r) => r.kind === kind);
	return {
		trackId: track.id,
		title: track.title,
		artist: artistNames(library, track) || `Ibomb's Music`,
		album: album?.title ?? '',
		artwork: cover != null ? assetUrl(cover, 700) : undefined,
		sources: {
			original: has('original') ? streamUrl(track.id, 'original') : undefined,
			opus: has('opus') ? streamUrl(track.id, 'opus') : undefined,
		},
	};
};

export const PlaybackManager = ({ ref }: { ref: RefObject<PlayingManagerContext> }) => {
	const [songs, setSongs] = useLocalStorage<SessionTrack[]>({
		key: SONGS_KEY,
		defaultValue: [],
		serialize: JSON.stringify,
		deserialize: (v) => JSON.parse(v ?? '[]'),
	});
	const [, setIndex] = useLocalStorage({ key: INDEX_KEY, defaultValue: 0 });
	const { library } = useLibrary();
	const [preferOriginal] = usePreferOriginal();
	const snapshot = usePlayerSnapshot();
	const restored = useRef(false);

	ref.current.startSession = (session) => {
		if (!library) return;
		const kept = session.songs.map(({ id, title }) => ({ id, title }));
		setSongs(kept);
		// A new session replaces the saved one
		restored.current = true;
		player.send({
			type: 'load',
			queue: kept.map((song) => queueItem(library, song)),
			index: Math.max(Math.min(kept.length - 1, session.start), 0),
			position: 0,
			autoplay: true,
		});
	};
	ref.current.playing = snapshot.index != null ? (songs[snapshot.index] ?? null) : null;

	// The last session comes back paused where it was
	useEffect(() => {
		if (restored.current || !library) return;
		restored.current = true;
		player.ready.then(async () => {
			// The app's player kept going while the page reloaded, maybe a page
			// with its own saved songs (offline or online), so show what it has
			if (player.getSnapshot().index != null) {
				if (IN_APP && (await NATIVE_API) >= 5) {
					const { commands } = await import('../../player/bindings');
					const queue = await commands.playerQueue();
					if (queue.length) setSongs(queue.map((q) => ({ id: q.trackId, title: q.title })));
				}
				return;
			}
			player.send({ type: 'setVolume', volume: Number(localStorage.getItem(VOLUME_KEY) ?? 1) });
			const saved: SessionTrack[] = JSON.parse(localStorage.getItem(SONGS_KEY) ?? '[]');
			if (!saved.length) return;
			player.send({
				type: 'load',
				queue: saved.map((song) => queueItem(library, song)),
				index: Math.min(Number(localStorage.getItem(INDEX_KEY)) || 0, saved.length - 1),
				position: Number(localStorage.getItem(POSITION_KEY)) || 0,
				autoplay: false,
			});
		});
	}, [library]);

	useEffect(() => player.send({ type: 'setPreferOriginal', prefer: preferOriginal }), [preferOriginal]);
	useEffect(() => {
		if (snapshot.index != null) setIndex(snapshot.index);
	}, [snapshot.index]);
	useEffect(() => localStorage.setItem(VOLUME_KEY, String(snapshot.volume)), [snapshot.volume]);
	useInterval(
		() => {
			const { index, position } = player.getSnapshot();
			if (index != null) localStorage.setItem(POSITION_KEY, String(position));
		},
		1000,
		{ autoInvoke: true },
	);
	useEffect(
		() =>
			player.onEvent((event) => {
				if (event.type === 'listened') recordPlay(event.trackId).catch(console.error);
			}),
		[],
	);

	const song = snapshot.index != null ? songs[snapshot.index] : undefined;
	const track = song && library?.tracks.get(song.id);
	if (!library || !track) {
		return null;
	}

	return (
		<Playback
			track={track}
			album={track.albumId != null ? library.albums.get(track.albumId) : undefined}
			artist={artistNames(library, track)}
			snapshot={snapshot}
		/>
	);
};
