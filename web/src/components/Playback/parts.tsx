// Pieces of the playback bar that work with any player, the app's or a shared link's
import { ActionIcon, Box, Group, Loader, Stack } from '@mantine/core';
import { PointerEvent, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { TbPlayerPauseFilled, TbPlayerPlayFilled } from 'react-icons/tb';
import type { PlayerBackend } from '../../player/backend';
import type { PlayerSnapshot } from '../../player/bindings';
import * as classes from './Playback.css';

type PartProps = { player: PlayerBackend; snapshot: PlayerSnapshot };

/** Past this, back restarts the song instead of going back */
const RESTART_AFTER = 3;

export const formatSeconds = (seconds: number): string => {
	const s = Math.floor(seconds);
	return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
};

const clamp = (n: number, min: number, max: number): number => Math.min(Math.max(n, min), max);

export const back = (player: PlayerBackend, snapshot: PlayerSnapshot) =>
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
export const PlayPause = ({ player, snapshot, size }: PartProps & { size: number }) => {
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
export const useJumped = ({ playId, position }: PlayerSnapshot) => {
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
export const SNAP = { transition: 'none' };

/** Seconds between positions, which the bars take to slide. The app's player sets its own */
let every: number | undefined;
const positionEvery = () =>
	(every ??= (parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--position-ms')) || 250) / 1000);

/** Where bars slide to: playing, where it'll be by the next position, so they aren't a step behind */
export const aheadFraction = ({ position, duration, status }: PlayerSnapshot) =>
	duration ? Math.min((position + (status === 'playing' ? positionEvery() : 0)) / duration, 1) : 0;

/** Drags on touch too, only seeking once let go */
export const Scrubber = ({ player, snapshot, stacked }: PartProps & { stacked?: boolean }) => {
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
