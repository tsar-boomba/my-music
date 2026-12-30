import { ActionIcon, Box, Button, Center, Group, Loader, Stack, Text, Title } from '@mantine/core';
import { useEffect, useState, useSyncExternalStore } from 'react';
import { TbLinkOff, TbMusic, TbPlayerPlayFilled, TbPlayerSkipBackFilled, TbPlayerSkipForwardFilled } from 'react-icons/tb';
import { apiUrl, staticUrl } from '../api';
import { PageHeader } from '../components/Library/PageHeader';
import * as listClasses from '../components/Library/Library.css';
import * as coverClasses from '../components/Playback/AlbumCover.css';
import { PlayPause, Scrubber, back, formatSeconds } from '../components/Playback/parts';
import type { QueueItem } from '../player/bindings';
import { WebBackend } from '../player/web';
import type { PublicShare } from '../types/PublicShare';
import type { SharedTrack } from '../types/SharedTrack';
import { pressKeys } from '../utils/gestures';
import { trackGain } from '../utils/loudness';
import * as classes from './Shared.css';

const TOKEN = location.pathname.split('/').filter(Boolean).pop() ?? '';
const shareUrl = apiUrl(`/public/shares/${encodeURIComponent(TOKEN)}`);
const coverUrl = (id: number, size: number) => `${shareUrl}/covers/${id}?size=${size}`;

// Visitors' plays aren't anyone's to count
const player = new WebBackend(null);

const queueItem = (share: PublicShare, track: SharedTrack): QueueItem => ({
	trackId: track.id,
	title: track.title,
	artist: track.artist,
	album: track.album ?? '',
	artwork: track.coverId != null ? coverUrl(track.coverId, 700) : undefined,
	// Whichever file the server picks
	sources: track.version != null ? { opus: `${shareUrl}/tracks/${track.id}/stream?v=${track.version}` } : {},
	albumId: track.albumId ?? undefined,
	gain: trackGain({ tracksArray: share.tracks }, track),
});

const play = (share: PublicShare, index: number) =>
	player.send({
		type: 'load',
		queue: share.tracks.map((track) => queueItem(share, track)),
		index,
		position: 0,
		autoplay: true,
	});

const Cover = ({ id, w, size }: { id: number | null; w: number | string; size: number }) => {
	const [loaded, setLoaded] = useState(false);
	return (
		<div className={coverClasses.cover} data-loaded={loaded || undefined} style={{ width: w }}>
			{!loaded && <TbMusic className={coverClasses.placeholder} />}
			{id != null && (
				<img
					src={coverUrl(id, size)}
					alt=''
					loading='lazy'
					className={coverClasses.image}
					data-loaded={loaded || undefined}
					onLoad={() => setLoaded(true)}
				/>
			)}
		</div>
	);
};

export const Shared = () => {
	const [share, setShare] = useState<PublicShare>();
	const [failed, setFailed] = useState<'gone' | 'error'>();
	const load = () => {
		setFailed(undefined);
		fetch(shareUrl)
			.then(async (res) => {
				if (!res.ok) return setFailed(res.status === 404 ? 'gone' : 'error');
				const opened: PublicShare = await res.json();
				// Signed in, it's in their library already
				if (opened.appPath) location.replace(staticUrl(opened.appPath));
				else setShare(opened);
			})
			.catch(() => setFailed('error'));
	};
	useEffect(load, []);
	useEffect(() => {
		if (share) document.title = share.title;
	}, [share]);

	if (failed) {
		return (
			<Center h='100dvh' p='md'>
				<Stack align='center' gap='xs'>
					<TbLinkOff size={32} />
					<Text fw={600}>{failed === 'gone' ? "This link doesn't work" : "Couldn't load this"}</Text>
					{failed === 'gone' ? (
						<Text size='sm' c='dimmed' ta='center'>
							It may have expired or been turned off
						</Text>
					) : (
						<Button variant='light' color='gray' onClick={load}>
							Try Again
						</Button>
					)}
				</Stack>
			</Center>
		);
	}
	if (!share) {
		return (
			<Center h='100dvh'>
				<Loader />
			</Center>
		);
	}
	return (
		<div className={classes.page}>
			<div className={classes.content}>
				<Stack p='md' gap='lg' maw={800} mx='auto'>
					<PageHeader
						art={<Cover id={share.coverId} size={700} w='min(100%, 220px)' />}
						title={share.title}
						subtitle={[
							share.kind === 'playlist' ? 'Playlist' : share.artist,
							share.year,
							share.kind !== 'track' && `${share.tracks.length} ${share.tracks.length === 1 ? 'song' : 'songs'}`,
						]
							.filter(Boolean)
							.join(' · ')}
					>
						<Button
							leftSection={<TbPlayerPlayFilled />}
							disabled={!share.tracks.length}
							onClick={() => play(share, 0)}
						>
							Play
						</Button>
					</PageHeader>
					{share.kind !== 'track' && <Songs share={share} />}
				</Stack>
			</div>
			<Bar share={share} />
		</div>
	);
};

const Songs = ({ share }: { share: PublicShare }) => {
	const playingId = useSyncExternalStore(player.subscribe, () => player.getSnapshot().trackId);
	return (
		<div>
			{share.tracks.map((track, i) => (
				<div
					key={i}
					role='button'
					tabIndex={0}
					onKeyDown={pressKeys}
					className={`${listClasses.row} ${classes.row}`}
					onClick={() => play(share, i)}
				>
					{share.kind === 'album' ? (
						<Text c='dimmed' w={24} ta='right' size='sm'>
							{i + 1}
						</Text>
					) : (
						<Cover id={track.coverId} size={100} w={44} />
					)}
					<Box flex={1} miw={0}>
						<Text truncate fw={500} className={track.id === playingId ? listClasses.playing : undefined}>
							{track.title}
						</Text>
						<Text truncate size='sm' c='dimmed'>
							{track.artist}
						</Text>
					</Box>
					{track.durationMs != null && (
						<Text size='sm' c='dimmed'>
							{formatSeconds(track.durationMs / 1000)}
						</Text>
					)}
				</div>
			))}
		</div>
	);
};

const Bar = ({ share }: { share: PublicShare }) => {
	const snapshot = useSyncExternalStore(player.subscribe, player.getSnapshot);
	const [error, setError] = useState('');
	useEffect(() => player.onEvent((event) => event.type === 'error' && setError(event.message)), []);
	useEffect(() => {
		if (snapshot.status === 'playing') setError('');
	}, [snapshot.status]);
	const track = share.tracks.find((t) => t.id === snapshot.trackId);
	if (!track) return error ? <Text c='red' p='md' ta='center' children={error} /> : null;
	return (
		<div className={classes.bar}>
			<Stack gap={4} maw={800} mx='auto'>
				<Group gap='sm' wrap='nowrap'>
					<Cover key={track.coverId} id={track.coverId} size={100} w={44} />
					<Box flex={1} miw={0}>
						<Title order={6} lineClamp={1}>
							{track.title}
						</Title>
						<Text size='xs' c={error ? 'red' : 'dimmed'} truncate>
							{error || track.artist}
						</Text>
					</Box>
					{share.tracks.length > 1 && (
						<ActionIcon size='lg' aria-label='Back' onClick={() => back(player, snapshot)}>
							<TbPlayerSkipBackFilled size={18} />
						</ActionIcon>
					)}
					<PlayPause player={player} snapshot={snapshot} size={40} />
					{share.tracks.length > 1 && (
						<ActionIcon size='lg' aria-label='Next' onClick={() => player.send({ type: 'next' })}>
							<TbPlayerSkipForwardFilled size={18} />
						</ActionIcon>
					)}
				</Group>
				<Scrubber player={player} snapshot={snapshot} />
			</Stack>
		</div>
	);
};
