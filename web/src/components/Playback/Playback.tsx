import { LibraryTrack } from '../../types/LibraryTrack';
import { LibraryAlbum } from '../../types/LibraryAlbum';
import { ActionIcon, Badge, Box, Drawer, Group, Loader, Menu, Slider, Stack, Text, TextProps } from '@mantine/core';
import { PointerEvent, useEffect, useLayoutEffect, useRef, useState } from 'react';
import * as classes from './Playback.css';
import {
	TbArrowsShuffle,
	TbCheck,
	TbChevronDown,
	TbInfoCircle,
	TbPlayerPauseFilled,
	TbPlayerPlayFilled,
	TbPlayerSkipBackFilled,
	TbPlayerSkipForwardFilled,
	TbPlaylist,
	TbRepeat,
	TbRepeatOnce,
	TbVolume,
	TbVolumeOff,
} from 'react-icons/tb';
import { AlbumCover } from './AlbumCover';
import { fileTypeFromMime, renditionDetails, renditionLabel } from '../../utils/rendition';
import { useIsMobile } from '../Layout';
import { openSongDetailModal } from '../SongDetailModal/SongDetailModal';
import { player } from '../../player';
import type { PlayerSnapshot, SourceKind } from '../../player/bindings';
import { Rendition } from '../../types/Rendition';
import { Queue } from './Queue';
import { useLocation } from 'react-router';
import { Swipe, buzz, pressKeys, slide, useSwipe } from '../../utils/gestures';

const SOURCE_KINDS: string[] = ['original', 'opus'] satisfies SourceKind[];
/** Past this, back restarts the song instead of going back */
const RESTART_AFTER = 3;

export const formatSeconds = (seconds: number): string => {
	const s = Math.floor(seconds);
	return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
};

const clamp = (n: number, min: number, max: number): number => Math.min(Math.max(n, min), max);

type Props = {
	track: LibraryTrack;
	album: LibraryAlbum | undefined;
	artist: string;
	snapshot: PlayerSnapshot;
};

/** Controls for whichever player is playing, web or native */
export const Playback = (props: Props) => {
	const mobile = useIsMobile();
	const rendition = props.track.renditions.find((r) => r.kind === props.snapshot.source) ?? null;
	return mobile ? (
		<MiniPlayer {...props} rendition={rendition} />
	) : (
		<PlayerBar {...props} rendition={rendition} />
	);
};

type Shown = Props & { rendition: Rendition | null };

const back = (snapshot: PlayerSnapshot) =>
	player.send(snapshot.position > RESTART_AFTER ? { type: 'seek', seconds: 0 } : { type: 'prev' });

/** True once `on` has held this long */
const useAfter = (on: boolean, ms: number) => {
	const [after, setAfter] = useState(false);
	useEffect(() => {
		if (!on) return setAfter(false);
		const timer = setTimeout(() => setAfter(true), ms);
		return () => clearTimeout(timer);
	}, [on, ms]);
	return on && after;
};

/** Pressable while loading, it's going to play. A spinner only if that drags on */
const PlayPause = ({ snapshot, size }: { snapshot: PlayerSnapshot; size: number }) => {
	const playing = snapshot.status === 'playing' || snapshot.status === 'loading';
	const slow = useAfter(snapshot.status === 'loading', 1000);
	return (
		<ActionIcon
			variant='filled'
			color='orange'
			radius='100%'
			size={size}
			aria-label={playing ? 'Pause' : 'Play'}
			onClick={(e) => {
				e.stopPropagation();
				// What it shows, not a toggle, in case the player moved on since
				player.send({ type: playing ? 'pause' : 'play' });
			}}
		>
			{slow ? (
				<Loader size={size * 0.45} color='white' />
			) : playing ? (
				<TbPlayerPauseFilled size={size * 0.45} />
			) : (
				<TbPlayerPlayFilled size={size * 0.45} />
			)}
		</ActionIcon>
	);
};

/** A new song or a jump, which bars snap to instead of sliding there. For a
 * moment after, since another update in the same frame (like loading to
 * playing) would turn the slide back on before the snap is drawn */
const useJumped = ({ playId, position }: PlayerSnapshot) => {
	const last = useRef({ playId, position });
	const snapUntil = useRef(0);
	const gap = position - last.current.position;
	const jumped = playId !== last.current.playId || gap < 0 || gap > 3;
	useLayoutEffect(() => {
		if (jumped) snapUntil.current = performance.now() + 150;
		last.current = { playId, position };
	});
	return jumped || performance.now() < snapUntil.current;
};
const SNAP = { transition: 'none' };

/** Seconds between positions, which the bars take to slide. The app's player sets its own */
let every: number | undefined;
const positionEvery = () =>
	(every ??= (parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--position-ms')) || 250) / 1000);

/** Where bars slide to: playing, where it'll be by the next position, so they aren't a step behind */
const aheadFraction = ({ position, duration, status }: PlayerSnapshot) =>
	duration ? Math.min((position + (status === 'playing' ? positionEvery() : 0)) / duration, 1) : 0;

const Controls = ({ snapshot, big }: { snapshot: PlayerSnapshot; big?: boolean }) => {
	const { shuffle, loopMode } = snapshot;
	const size = big ? 'xl' : 'lg';
	const icon = big ? 26 : 18;
	return (
		<Group justify='center' gap={big ? 'lg' : 'xs'} wrap='nowrap'>
			<ActionIcon
				size={size}
				color={shuffle ? 'orange' : 'gray'}
				aria-label='Shuffle'
				onClick={() => player.send({ type: 'setShuffle', shuffle: !shuffle })}
			>
				<TbArrowsShuffle size={icon * 0.8} />
			</ActionIcon>
			<ActionIcon size={size} aria-label='Back' onClick={() => back(snapshot)}>
				<TbPlayerSkipBackFilled size={icon} />
			</ActionIcon>
			<PlayPause snapshot={snapshot} size={big ? 72 : 40} />
			<ActionIcon size={size} aria-label='Next' onClick={() => player.send({ type: 'next' })}>
				<TbPlayerSkipForwardFilled size={icon} />
			</ActionIcon>
			<ActionIcon
				size={size}
				aria-label='Repeat'
				onClick={() =>
					player.send({
						type: 'setLoop',
						mode: loopMode === 'queue' ? 'song' : 'queue',
					})
				}
			>
				{loopMode === 'queue' ? <TbRepeat size={icon * 0.8} /> : <TbRepeatOnce size={icon * 0.8} />}
			</ActionIcon>
		</Group>
	);
};

/** Drags on touch too, only seeking once let go */
const Scrubber = ({ snapshot, stacked }: { snapshot: PlayerSnapshot; stacked?: boolean }) => {
	const { position, buffered } = snapshot;
	const duration = snapshot.duration ?? 0;
	const [drag, setDrag] = useState<number | null>(null);
	const at = (e: PointerEvent<HTMLDivElement>) => {
		const { x, width } = e.currentTarget.getBoundingClientRect();
		return clamp((e.clientX - x) / width, 0, 1);
	};
	const played = drag ?? aheadFraction(snapshot);
	const snap = useJumped(snapshot) ? SNAP : undefined;
	const shownSeconds = drag != null ? drag * duration : position;

	const bar = (
		<div
			className={classes.scrubber}
			role='slider'
			tabIndex={0}
			aria-label='Position'
			aria-valuemax={duration}
			aria-valuenow={shownSeconds}
			aria-valuetext={formatSeconds(shownSeconds)}
			onKeyDown={(e) => {
				const by = { ArrowLeft: -5, ArrowRight: 5 }[e.key];
				if (by) player.send({ type: 'seek', seconds: clamp(position + by, 0, duration) });
			}}
			data-no-swipe
			data-dragging={drag != null || undefined}
			data-disabled={!duration || undefined}
			data-touch={stacked || undefined}
			onPointerDown={(e) => {
				if (!duration) return;
				e.currentTarget.setPointerCapture(e.pointerId);
				setDrag(at(e));
			}}
			onPointerMove={(e) => drag != null && setDrag(at(e))}
			onPointerUp={(e) => {
				if (drag == null) return;
				player.send({ type: 'seek', seconds: at(e) * duration });
				setDrag(null);
			}}
			onPointerCancel={() => setDrag(null)}
		>
			<div className={classes.rail}>
				<div
					className={classes.buffered}
					style={{
						width: `${duration ? ((position + buffered) / duration) * 100 : 0}%`,
					}}
				/>
				<div className={classes.played} style={{ transform: `scaleX(${played})`, ...snap }} />
			</div>
			<div className={classes.thumbTrack} style={{ transform: `translateX(${played * 100}%)`, ...snap }}>
				<div className={classes.thumb} />
			</div>
		</div>
	);
	const times = [formatSeconds(shownSeconds), duration ? formatSeconds(duration) : '--:--'];

	if (stacked) {
		return (
			<Stack gap={2}>
				{bar}
				<Group justify='space-between' className={classes.time}>
					<span>{times[0]}</span>
					<span>{times[1]}</span>
				</Group>
			</Stack>
		);
	}
	return (
		<Group gap='xs' wrap='nowrap' className={classes.time}>
			<span style={{ width: 40, textAlign: 'right' }}>{times[0]}</span>
			<Box flex={1}>{bar}</Box>
			<span style={{ width: 40 }}>{times[1]}</span>
		</Group>
	);
};

const SourceMenu = ({
	track,
	rendition,
	below,
}: {
	track: LibraryTrack;
	rendition: Rendition;
	/** At the top of the screen, opening up would go under the status bar */
	below?: boolean;
}) => (
	<Menu position={below ? 'bottom-end' : 'top'}>
		<Menu.Target>
			<Badge component='button' variant='light' className={classes.source}>
				{rendition.codec ?? fileTypeFromMime(rendition.mimeType)}
			</Badge>
		</Menu.Target>
		<Menu.Dropdown>
			<Menu.Label>{renditionDetails(rendition)}</Menu.Label>
			{[...track.renditions]
				.sort((a, b) => Number(b.kind === 'original') - Number(a.kind === 'original'))
				.map((r) => (
					<Menu.Item
						key={r.assetId}
						leftSection={r.assetId === rendition.assetId ? <TbCheck /> : <Box w={14} />}
						disabled={!SOURCE_KINDS.includes(r.kind)}
						onClick={() => player.send({ type: 'setSource', kind: r.kind as SourceKind })}
					>
						{renditionLabel(r)}
					</Menu.Item>
				))}
		</Menu.Dropdown>
	</Menu>
);

/** Opens what's next */
const QueueButton = ({ size = 18 }: { size?: number }) => {
	const [open, setOpen] = useState(false);
	const mobile = useIsMobile();
	return (
		<>
			<ActionIcon size={size > 20 ? 'xl' : undefined} aria-label='Queue' onClick={() => setOpen(true)}>
				<TbPlaylist size={size} />
			</ActionIcon>
			<Drawer
				opened={open}
				onClose={() => setOpen(false)}
				position={mobile ? 'bottom' : 'right'}
				size={mobile ? '90%' : 'md'}
				title='Queue'
			>
				<Queue />
			</Drawer>
		</>
	);
};

/** Pixels a second a long line moves at */
const SCROLL_SPEED = 30;
/** How long a long line rests at its start between passes */
const SCROLL_REST_MS = 3000;
/** Space between the end of a long line and its repeat */
const SCROLL_GAP = 48;
/** How long the edges take to fade in and out around a pass */
const SCROLL_FADE_MS = 300;

/** One line of text that scrolls when it's too long to fit, resting between passes */
const Scrolling = ({ text, ...props }: TextProps & { text: string }) => {
	const box = useRef<HTMLDivElement>(null);
	const copy = useRef<HTMLSpanElement>(null);
	const moving = useRef<HTMLSpanElement>(null);
	// How far one pass moves, 0 when it fits
	const [distance, setDistance] = useState(0);

	useLayoutEffect(() => {
		const measure = () => {
			// Not rounded, so a pass ends exactly where it started
			const width = copy.current!.getBoundingClientRect().width;
			// clientWidth is rounded, so one that just fits isn't taken as too long
			setDistance(width > box.current!.clientWidth + 1 ? width + SCROLL_GAP : 0);
		};
		measure();
		const observer = new ResizeObserver(measure);
		observer.observe(box.current!);
		observer.observe(copy.current!);
		return () => observer.disconnect();
	}, [text]);

	// Frame by frame, so a pass ends exactly where the next starts and nothing restarts
	useEffect(() => {
		if (!distance || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
		const line = moving.current!;
		const edges = box.current!;
		const moveMs = (distance / SCROLL_SPEED) * 1000;
		let frame = 0;
		let timer = 0;
		const pass = () => {
			const start = performance.now();
			const step = (now: number) => {
				const t = Math.min(now - start, moveMs);
				// Faded edges only while it moves
				const fade = (Math.min(t, moveMs - t, SCROLL_FADE_MS) / SCROLL_FADE_MS) * 12;
				edges.style.setProperty('--scroll-fade', `${fade}px`);
				if (t < moveMs) {
					line.style.transform = `translateX(${(-t / moveMs) * distance}px)`;
					frame = requestAnimationFrame(step);
				} else {
					// The repeat sits where the start was, so this looks the same
					line.style.transform = '';
					timer = window.setTimeout(pass, SCROLL_REST_MS);
				}
			};
			frame = requestAnimationFrame(step);
		};
		timer = window.setTimeout(pass, SCROLL_REST_MS);
		return () => {
			cancelAnimationFrame(frame);
			window.clearTimeout(timer);
			line.style.transform = '';
			edges.style.removeProperty('--scroll-fade');
		};
	}, [distance, text]);

	return (
		<Text {...props} ref={box} className={classes.scrolling} data-scrolling={distance > 0 || undefined}>
			<span ref={moving} className={classes.scrollingText}>
				<span ref={copy}>{text}</span>
				{distance > 0 && (
					<span className={classes.scrollingRepeat} style={{ paddingLeft: SCROLL_GAP }}>
						{text}
					</span>
				)}
			</span>
		</Text>
	);
};

const Titles = ({ track, artist, size = 'sm' }: { track: LibraryTrack; artist: string; size?: string }) => (
	<Box miw={0}>
		<Scrolling size={size} fw={600} text={track.title} />
		<Scrolling size={size === 'sm' ? 'xs' : 'md'} c='dimmed' text={artist} />
	</Box>
);

const PlayerBar = ({ track, album, artist, snapshot, rendition }: Shown) => {
	const { volume, muted } = snapshot;
	return (
		<div className={classes.bar}>
			<Group gap='sm' wrap='nowrap' miw={0}>
				<AlbumCover track={track} album={album} w={56} size={100} canOpenModal />
				<Titles track={track} artist={artist} />
			</Group>
			<Stack gap={4}>
				<Controls snapshot={snapshot} />
				<Scrubber snapshot={snapshot} />
			</Stack>
			<Group gap='xs' justify='flex-end' wrap='nowrap'>
				{rendition && <SourceMenu track={track} rendition={rendition} />}
				<QueueButton />
				<ActionIcon aria-label='Mute' onClick={() => player.send({ type: 'setMuted', muted: !muted })}>
					{muted ? <TbVolumeOff size={18} /> : <TbVolume size={18} />}
				</ActionIcon>
				<Slider
					w={100}
					size='sm'
					color={muted ? 'gray' : undefined}
					label={null}
					value={muted ? 0 : volume * 100}
					onChange={(v) => player.send({ type: 'setVolume', volume: v / 100 })}
				/>
			</Group>
		</div>
	);
};

/** Past either, a swipe does its thing */
const FAR = 80;
const FAST = 0.4;
const flung = (d: number, v: number, far = FAR) => (d > 0 ? d > far || v > FAST : d < -far || v < -FAST);

/** Left for next, right for previous, eased back with the new song on it */
const skipSwipe = (moved: (s: Swipe) => HTMLElement | null) => ({
	onMove: (s: Swipe) => {
		const el = moved(s);
		slide(el, `translateX(${s.dx}px)`);
		if (el) el.style.opacity = String(1 - Math.min(Math.abs(s.dx) / 300, 0.6));
	},
	onEnd: (s: Swipe) => {
		const el = moved(s);
		slide(el, 'translateX(0)', true);
		if (el) el.style.opacity = '';
		// Flung back the other way calls it off
		if (!flung(s.dx, s.v) || s.v * s.dx < 0) return;
		buzz();
		player.send({ type: s.dx < 0 ? 'next' : 'prev' });
	},
});

const MiniPlayer = (props: Shown) => {
	const { track, album, artist, snapshot } = props;
	const [open, setOpen] = useState(false);
	// Going to an album or artist from inside it shows that page
	const { pathname } = useLocation();
	useEffect(() => setOpen(false), [pathname]);
	const played = aheadFraction(snapshot) * 100;
	const snap = useJumped(snapshot) ? SNAP : undefined;
	const skip = skipSwipe((s) => s.el.querySelector<HTMLElement>(`.${classes.miniInfo}`));
	// Up opens the sheet, sideways skips
	const swipe = useSwipe({
		axes: ['x', 'y'],
		onMove: (s) => {
			if (s.axis === 'x') return skip.onMove(s);
			slide(s.el, `translateY(${Math.max(Math.min(s.dy, 0), -90) / 3}px)`);
		},
		onEnd: (s) => {
			if (s.axis === 'x') return skip.onEnd(s);
			slide(s.el, 'translateY(0)', true);
			if (s.dy < 0 && flung(s.dy, s.v, 40)) setOpen(true);
		},
	});
	return (
		<>
			<div ref={swipe} className={classes.mini} role='button' tabIndex={0} onKeyDown={pressKeys} onClick={() => setOpen(true)}>
				<div className={classes.miniProgress} style={{ transform: `scaleX(${played / 100})`, ...snap }} />
				<div className={classes.miniInfo}>
					<AlbumCover track={track} album={album} w={44} size={100} radius='sm' />
					<Box flex={1} miw={0}>
						<Titles track={track} artist={artist} />
					</Box>
				</div>
				<PlayPause snapshot={snapshot} size={38} />
				<ActionIcon
					size='lg'
					aria-label='Next'
					onClick={(e) => {
						e.stopPropagation();
						player.send({ type: 'next' });
					}}
				>
					<TbPlayerSkipForwardFilled size={20} />
				</ActionIcon>
			</div>
			<Drawer
				opened={open}
				onClose={() => setOpen(false)}
				position='bottom'
				size='100%'
				withCloseButton={false}
				trapFocus={false}
				// It covers the page, so nothing behind can scroll anyway. iOS can mis-place
				// taps on the bottom bar once a lock's taken off
				lockScroll={false}
				padding={0}
				classNames={{ content: classes.sheetContent, body: classes.sheetBody }}
			>
				<NowPlaying {...props} close={() => setOpen(false)} />
			</Drawer>
		</>
	);
};

/** Pulled down it follows the finger, let go far or fast enough it closes */
const useSheetSwipe = (close: () => void) => {
	// Mantine's transition duration while dragging, put back once let go. Only the
	// duration changes, as Mantine sets the rest inline and wouldn't set them again
	const saved = useRef<string | null>(null);
	const timer = useRef(0);
	const sheet = (s: Swipe) => s.el.closest<HTMLElement>(`.${classes.sheetContent}`);
	const restore = (el: HTMLElement) => {
		if (saved.current === null) return;
		el.style.transitionDuration = saved.current;
		saved.current = null;
	};
	return useSwipe({
		axes: ['y'],
		onMove: (s) => {
			const el = sheet(s);
			if (!el) return;
			window.clearTimeout(timer.current);
			if (saved.current === null) saved.current = el.style.transitionDuration;
			el.style.transitionDuration = '0ms';
			el.style.transform = `translateY(${Math.max(s.dy, 0)}px)`;
		},
		onEnd: (s) => {
			const el = sheet(s);
			if (!el) return;
			if (s.dy > 0 && s.v >= 0 && flung(s.dy, s.v, el.offsetHeight / 4)) {
				// Mantine slides it the rest of the way from here
				restore(el);
				close();
				return;
			}
			el.style.transitionDuration = '200ms';
			el.style.transform = 'translateY(0)';
			timer.current = window.setTimeout(() => restore(el), 200);
		},
	});
};

/** The big cover skips like the mini player */
const SheetCover = ({ track, album }: { track: LibraryTrack; album: LibraryAlbum | undefined }) => {
	const swipe = useSwipe({ axes: ['x'], ...skipSwipe((s) => s.el.firstElementChild as HTMLElement | null) });
	return (
		<div ref={swipe} className={classes.sheetCover}>
			<AlbumCover track={track} album={album} w='min(100cqw, 100cqh)' size={700} radius='lg' />
		</div>
	);
};

const NowPlaying = ({ track, album, artist, snapshot, rendition, close }: Shown & { close: () => void }) => {
	const swipe = useSheetSwipe(close);
	return (
		<div ref={swipe} className={classes.sheet}>
			<Group justify='space-between'>
				<ActionIcon size='xl' aria-label='Close' onClick={close}>
					<TbChevronDown size={28} />
				</ActionIcon>
				<Group gap='xs'>
					{rendition && <SourceMenu track={track} rendition={rendition} below />}
					<QueueButton size={24} />
				</Group>
			</Group>
			<SheetCover track={track} album={album} />
			<Stack gap='lg'>
				<Group justify='space-between' wrap='nowrap' gap='xs'>
					<Titles track={track} artist={artist} size='xl' />
					<ActionIcon size='lg' aria-label='Details' onClick={() => openSongDetailModal({ track, album })}>
						<TbInfoCircle size={22} />
					</ActionIcon>
				</Group>
				<Scrubber snapshot={snapshot} stacked />
				<Controls snapshot={snapshot} big />
			</Stack>
		</div>
	);
};
