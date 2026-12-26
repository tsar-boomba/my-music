import {
	createContext,
	ReactNode,
	RefObject,
	useContext,
	useEffect,
	useRef,
	useState,
	useSyncExternalStore,
} from 'react';
import { Playback } from './Playback';
import { useLocalStorage } from '@mantine/hooks';
import { LibraryMaps, artistNames, useLibrary } from '../../utils/maps';
import { player, usePlayerSnapshot } from '../../player';
import type { QueueItem } from '../../player/bindings';
import { assetUrl, streamUrl } from '../../api';
import { mutate } from 'swr';
import { recordPlay } from '../../utils/playlists';
import { useLeveling, usePreferOriginal } from '../../utils/usePreferOriginal';
import { trackGain } from '../../utils/loudness';
import { IN_APP, NATIVE_API } from '../../inApp';
import { notifications } from '@mantine/notifications';
import { usePlayableIds } from '../../utils/downloads';

/** The app's player keeps the session itself, the page only shows it */
const PLAYER_KEEPS_SESSION = NATIVE_API.then((api) => api >= 1);

// Kept small since the whole session lives in localStorage
export type SessionTrack = { id: number; title: string };

export type SessionInit = {
	songs: SessionTrack[];
	start: number;
};

export type PlayingManagerContext = {
	startSession: (session: SessionInit) => void;
	addToQueue: (songs: SessionTrack[]) => void;
	/** Likely to play soon, like when it's pressed */
	prepare: (song: SessionTrack) => void;
	playing: SessionTrack | null;
};

const SONGS_KEY = 'session.songs';
/** The user's queue, put back when the page reloads */
const QUEUED_KEY = 'session.queued';
const INDEX_KEY = 'session.playing';
const POSITION_KEY = 'player.secondsPlayed';
const VOLUME_KEY = 'playback.volume';

const playbackContext = createContext<{
	playing: () => SessionTrack | null;
	startSession: (session: SessionInit) => void;
	addToQueue: (songs: SessionTrack[]) => void;
	prepare: (song: SessionTrack) => void;
}>({
	playing: () => null,
	prepare: () => {},
	startSession: (_) => console.log('default setPlaying unreachable'),
	addToQueue: (_) => console.log('default addToQueue unreachable'),
});

export const usePlayback = () => useContext(playbackContext);

/** The loaded songs, which the player's indexes point into */
export const useSessionSongs = () =>
	useLocalStorage<SessionTrack[]>({
		key: SONGS_KEY,
		defaultValue: [],
		serialize: JSON.stringify,
		deserialize: (v) => JSON.parse(v ?? '[]'),
	});

/** Older apps only say which loaded song is playing */
const playingId = (trackId: number | null | undefined, index: number | null, songs: SessionTrack[]) =>
	trackId ?? (index != null ? songs[index]?.id : undefined);

/** Only changes with the song, not every position update */
export const usePlayingTrackId = (): number | undefined => {
	const trackId = useSyncExternalStore(player.subscribe, () => player.getSnapshot().trackId);
	const index = useSyncExternalStore(player.subscribe, () => player.getSnapshot().index);
	const [songs] = useSessionSongs();
	return playingId(trackId, index, songs);
};

/** What plays next */
export const usePlayerQueue = () => useSyncExternalStore(player.subscribe, player.getQueue);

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
				addToQueue: (songs: SessionTrack[]) => ref.current.addToQueue(songs),
				prepare: (song: SessionTrack) => ref.current.prepare(song),
			}}
		>
			{children}
		</playbackContext.Provider>
	);
};

/** Offline, only the songs that can play, starting from the one picked or
 * the next that can. Null when none can */
const playableSession = (session: SessionInit, playable: Set<number> | null): SessionInit | null => {
	if (!playable) return session;
	const songs = session.songs.filter((s) => playable.has(s.id));
	if (!songs.length) return null;
	const next = session.songs.slice(session.start).find((s) => playable.has(s.id));
	return { songs, start: next ? songs.indexOf(next) : 0 };
};

const NOTHING_HERE = () =>
	notifications.show({ message: "None of these songs are on this device, they'll play once you're back online" });

/** What the player needs for a song, including what the OS shows */
const queueItem = (library: LibraryMaps, song: SessionTrack): QueueItem => {
	const track = library.tracks.get(song.id);
	if (!track) {
		// Deleted since, the player says it can't play it
		return { trackId: song.id, title: song.title, artist: '', album: '', sources: {} };
	}
	const album = track.albumId != null ? library.albums.get(track.albumId) : undefined;
	const cover = track.coverAssetId ?? album?.coverAssetId;
	const file = (kind: string) => track.renditions.find((r) => r.kind === kind);
	return {
		trackId: track.id,
		title: track.title,
		artist: artistNames(library, track) || `Ibomb's Music`,
		album: album?.title ?? '',
		artwork: cover != null ? assetUrl(cover, 700) : undefined,
		sources: {
			original: file('original') && streamUrl(track.id, 'original', file('original')?.assetId),
			opus: file('opus') && streamUrl(track.id, 'opus', file('opus')?.assetId),
		},
		albumId: track.albumId ?? undefined,
		gain: trackGain(library, track),
	};
};

export const PlaybackManager = ({ ref }: { ref: RefObject<PlayingManagerContext> }) => {
	const [songs, setSongs] = useSessionSongs();
	const queue = usePlayerQueue();
	const [, setIndex] = useLocalStorage({ key: INDEX_KEY, defaultValue: 0 });
	const { library } = useLibrary();
	const [preferOriginal] = usePreferOriginal();
	const snapshot = usePlayerSnapshot();
	const playable = usePlayableIds();
	const restored = useRef(false);
	/** Read before the effects below save over them */
	const [before] = useState(() => ({
		volume: Number(localStorage.getItem(VOLUME_KEY) ?? 1),
		queued: JSON.parse(localStorage.getItem(QUEUED_KEY) ?? '[]') as SessionTrack[],
	}));
	/** A song was picked, the saved session mustn't replace it */
	const started = useRef(false);
	/** Saved by the page, in the browser and older apps */
	const [pageKeeps, setPageKeeps] = useState(!IN_APP);
	useEffect(() => void PLAYER_KEEPS_SESSION.then((player) => setPageKeeps(!player)), []);

	ref.current.startSession = (picked) => {
		if (!library) return;
		const session = playableSession(picked, playable);
		if (!session) return NOTHING_HERE();
		const kept = session.songs.map(({ id, title }) => ({ id, title }));
		if (pageKeeps) setSongs(kept);
		// A new session replaces the saved one
		restored.current = true;
		started.current = true;
		player.send({
			type: 'load',
			queue: kept.map((song) => queueItem(library, song)),
			index: Math.max(Math.min(kept.length - 1, session.start), 0),
			position: 0,
			autoplay: true,
		});
	};
	ref.current.prepare = (song) => {
		if (library) player.prepare?.(queueItem(library, song));
	};
	ref.current.addToQueue = (picked) => {
		if (!library) return;
		const added = playable ? picked.filter((s) => playable.has(s.id)) : picked;
		if (!added.length) return NOTHING_HERE();
		player.send({ type: 'enqueue', items: added.map((song) => queueItem(library, song)) });
	};
	const playingTrack = playingId(snapshot.trackId, snapshot.index, songs);
	ref.current.playing =
		playingTrack != null ? { id: playingTrack, title: library?.tracks.get(playingTrack)?.title ?? '' } : null;

	// The last session comes back paused where it was
	useEffect(() => {
		if (restored.current || !library) return;
		restored.current = true;
		player.ready.then(async () => {
			if (started.current) return;
			// It's back already if there was one, this page's would be another
			// server's or older
			if (await PLAYER_KEEPS_SESSION) return;
			// The app's player kept going while the page reloaded, maybe a page
			// with its own saved songs (offline or online), so show what it has
			const now = player.getSnapshot();
			if (now.trackId != null || now.index != null) {
				if (IN_APP) {
					const { commands } = await import('../../player/bindings');
					const queue = await commands.playerQueue();
					if (queue.length && !started.current) setSongs(queue.map((q) => ({ id: q.trackId, title: q.title })));
				}
				return;
			}
			player.send({ type: 'setVolume', volume: before.volume });
			const { queued } = before;
			if (queued.length) player.send({ type: 'enqueue', items: queued.map((song) => queueItem(library, song)) });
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
	const [leveling] = useLeveling();
	useEffect(() => player.send({ type: 'setLeveling', on: leveling }), [leveling]);
	useEffect(() => {
		if (pageKeeps && snapshot.index != null) setIndex(snapshot.index);
	}, [snapshot.index]);
	useEffect(() => {
		if (pageKeeps) localStorage.setItem(VOLUME_KEY, String(snapshot.volume));
	}, [snapshot.volume]);
	useEffect(() => {
		// Only once the saved one is back, else an empty queue would replace it
		if (!pageKeeps || !restored.current) return;
		const kept = queue.queued.map((q) => ({ id: q.item.trackId, title: q.item.title }));
		localStorage.setItem(QUEUED_KEY, JSON.stringify(kept));
	}, [queue]);
	// Saved as it moves, at most once a second while playing. No timer, so nothing runs while it's still
	const savedAt = useRef(0);
	useEffect(() => {
		if (!pageKeeps || snapshot.index == null) return;
		if (snapshot.status === 'playing' && Date.now() - savedAt.current < 1000) return;
		savedAt.current = Date.now();
		// A queued song's place isn't in the loaded one it'd restore
		localStorage.setItem(POSITION_KEY, String(snapshot.queued ? 0 : snapshot.position));
	}, [snapshot.position, snapshot.status]);
	useEffect(
		() =>
			player.onEvent((event) => {
				if (event.type === 'error') notifications.show({ message: event.message, color: 'red' });
				if (event.type !== 'listened') return;
				if (event.recorded) mutate('/plays/recent');
				else recordPlay(event.trackId).catch(console.error);
			}),
		[],
	);

	const track = playingTrack != null ? library?.tracks.get(playingTrack) : undefined;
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
