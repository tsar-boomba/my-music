import { style } from '@vanilla-extract/css';
import { hover, line } from '../../theme.css';

/** How often the position comes, bars animate over it. The app's player sets its own */
const POSITION_MS = 'var(--position-ms, 250ms)';
/** Moved by transform, so animating it needs no layout */
const MOVING = `transform ${POSITION_MS} linear`;

export const bar = style({
	display: 'grid',
	gridTemplateColumns: 'minmax(0, 1fr) minmax(300px, 560px) minmax(0, 1fr)',
	alignItems: 'center',
	gap: 'var(--mantine-spacing-lg)',
	padding: '10px var(--mantine-spacing-md)',
});

export const time = style({
	fontSize: 'var(--mantine-font-size-xs)',
	color: 'var(--mantine-color-dimmed)',
	fontVariantNumeric: 'tabular-nums',
});

export const scrubber = style({
	position: 'relative',
	padding: '8px 0',
	cursor: 'pointer',
	touchAction: 'none',
	selectors: {
		'&[data-disabled]': { cursor: 'default' },
	},
});

/** Spans the bar, moved along by the played fraction */
export const thumbTrack = style({
	position: 'absolute',
	inset: 0,
	pointerEvents: 'none',
	transition: MOVING,
	selectors: {
		[`${scrubber}[data-dragging] &`]: { transition: 'none' },
	},
});

export const thumb = style({
	position: 'absolute',
	top: '50%',
	left: 0,
	width: 12,
	height: 12,
	borderRadius: '50%',
	background: 'var(--mantine-primary-color-filled)',
	transform: 'translate(-50%, -50%) scale(0)',
	transition: 'transform 100ms',
	selectors: {
		[`${scrubber}:hover &, ${scrubber}[data-dragging] &, ${scrubber}[data-touch] &`]: {
			transform: 'translate(-50%, -50%) scale(1)',
		},
	},
});

export const rail = style({
	position: 'relative',
	height: 4,
	borderRadius: 2,
	overflow: 'hidden',
	backgroundColor: line,
});

export const buffered = style({
	position: 'absolute',
	inset: '0 auto 0 0',
	backgroundColor: 'light-dark(var(--mantine-color-gray-4), var(--mantine-color-dark-3))',
});

export const played = style({
	position: 'absolute',
	inset: 0,
	transformOrigin: 'left',
	backgroundColor: 'var(--mantine-primary-color-filled)',
	transition: MOVING,
	selectors: {
		[`${scrubber}[data-dragging] &`]: { transition: 'none' },
	},
});

export const source = style({
	cursor: 'pointer',
	border: 'none',
	flexShrink: 0,
});

export const mini = style({
	position: 'relative',
	display: 'flex',
	alignItems: 'center',
	gap: 'var(--mantine-spacing-sm)',
	width: '100%',
	padding: '8px 8px 8px 10px',
	cursor: 'pointer',
	// Swiped, never scrolled
	touchAction: 'none',
	':active': { backgroundColor: hover },
});

/** The part of the mini player that slides when skipping */
export const miniInfo = style({
	flex: 1,
	minWidth: 0,
	display: 'flex',
	alignItems: 'center',
	gap: 'var(--mantine-spacing-sm)',
});

export const miniProgress = style({
	position: 'absolute',
	top: -1,
	left: 0,
	width: '100%',
	height: 2,
	transformOrigin: 'left',
	backgroundColor: 'var(--mantine-primary-color-filled)',
	transition: MOVING,
});

/** Pulled down by hand to close */
export const sheetContent = style({});

export const sheetBody = style({
	height: '100%',
});

export const sheet = style({
	display: 'flex',
	flexDirection: 'column',
	justifyContent: 'space-between',
	gap: 'var(--mantine-spacing-md)',
	height: '100%',
	touchAction: 'none',
	padding: `calc(env(safe-area-inset-top) + 8px) var(--mantine-spacing-lg) calc(env(safe-area-inset-bottom) + var(--mantine-spacing-xl))`,
});

export const sheetCover = style({
	flex: 1,
	minHeight: 0,
	display: 'flex',
	alignItems: 'center',
	justifyContent: 'center',
	// Square, as big as fits
	containerType: 'size',
});

/** Clips a line that's too long, its edges fading by `--scroll-fade` while it moves */
export const scrolling = style({
	overflow: 'hidden',
	whiteSpace: 'nowrap',
	selectors: {
		'&[data-scrolling]': {
			maskImage:
				'linear-gradient(to right, transparent, black var(--scroll-fade, 0px), black calc(100% - var(--scroll-fade, 0px)), transparent)',
		},
	},
});

export const scrollingText = style({
	display: 'inline-block',
	position: 'relative',
});

/** Out of the layout, so the line is as wide as one copy, scrolling or not */
export const scrollingRepeat = style({
	position: 'absolute',
	left: '100%',
	top: 0,
});
