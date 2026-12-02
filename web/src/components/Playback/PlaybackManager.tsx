import {
	createContext,
	ReactNode,
	RefObject,
	useContext,
	useMemo,
	useRef,
	useState,
} from 'react';
import { Playback, PlayerState } from './Playback';
import { useInterval, useLocalStorage } from '@mantine/hooks';
import { useLibrary } from '../../utils/maps';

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

const shuffleArray = <T extends unknown>(array: T[]): T[] => {
	for (let i = array.length - 1; i > 0; i--) {
		const j = Math.floor(Math.random() * (i + 1));
		[array[i], array[j]] = [array[j], array[i]]; // Swap elements
	}
	return array;
};

const playbackContext = createContext<{
	playing: () => SessionTrack | null;
	startSession: (session: SessionInit) => void;
}>({
	playing: () => null,
	startSession: (_) => console.log('default setPlaying unreachable'),
});

export const usePlayback = () => useContext(playbackContext);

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
				startSession: (session: SessionInit) =>
					ref.current.startSession(session),
			}}
		>
			{children}
		</playbackContext.Provider>
	);
};

export const PlaybackManager = ({
	ref,
}: {
	ref: RefObject<PlayingManagerContext>;
}) => {
	const [songs, setSongs] = useLocalStorage<SessionTrack[]>({
		key: 'session.songs',
		defaultValue: [],
		serialize: JSON.stringify,
		deserialize: (v) => JSON.parse(v ?? '[]'),
	});
	const [playing, setPlaying] = useLocalStorage({
		key: 'session.playing',
		defaultValue: 0,
	});
	const song: SessionTrack | null = songs[playing] ?? null;
	const { library } = useLibrary();
	const playerStateRef = useRef<PlayerState>({
		playState: 'none',
		loopState: 'loop',
		muted: false,
		shuffle: 'none',
		volume: 1,
		secondsPlayed: Number(localStorage.getItem('player.secondsPlayed')),
	});
	const isRestored = useRef(true);
	const [playCount, setPlayCount] = useState(0);

	ref.current.startSession = (session) => {
		setSongs(session.songs.map(({ id, title }) => ({ id, title })));
		setPlaying(Math.max(Math.min(session.songs.length - 1, session.start), 0));
		setPlayCount((n) => n + 1);
		isRestored.current = false;
	};
	ref.current.playing = song;

	useInterval(
		() => {
			localStorage.setItem(
				'player.secondsPlayed',
				playerStateRef.current.secondsPlayed.toString(),
			);
		},
		1000,
		{ autoInvoke: true },
	);
	const normalIndices = useMemo(() => Array.from(songs.keys()), [songs]);
	const shuffledIndices = useMemo(
		() => shuffleArray(Array.from(songs.keys())),
		[songs],
	);

	if (!songs.length || !song || !library) {
		return null;
	}

	const track = library.tracks.get(song.id);

	if (!track) {
		return null;
	}

	const playerState = playerStateRef.current;
	// Steps from where the current song sits in the order, shuffled or not
	const stepIndex = (shuffle: boolean, by: 1 | -1) => {
		const source = shuffle ? shuffledIndices : normalIndices;
		const position = Math.max(source.indexOf(playing), 0);
		return source[(position + by + source.length) % source.length];
	};
	const nextIndex = (shuffle: boolean) => stepIndex(shuffle, 1);
	const prevIndex = (shuffle: boolean) => stepIndex(shuffle, -1);

	return (
		<div>
			<Playback
				track={track}
				isRestored={isRestored.current}
				album={track.albumId != null ? library.albums.get(track.albumId) : undefined}
				playerStateRef={playerStateRef}
				playCount={playCount}
				playNext={() => {
					isRestored.current = false;
					setPlaying(nextIndex(playerState.shuffle === 'shuffle'));
					setPlayCount((n) => n + 1);
				}}
				playPrev={() => {
					isRestored.current = false;
					setPlaying(prevIndex(playerState.shuffle === 'shuffle'));
					setPlayCount((n) => n + 1);
				}}
				peekNext={() => {
					return songs[nextIndex(playerState.shuffle === 'shuffle')];
				}}
				peekPrev={() => {
					return songs[prevIndex(playerState.shuffle === 'shuffle')];
				}}
			/>
		</div>
	);
};
