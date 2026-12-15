import { style } from '@vanilla-extract/css';
import { hover, line, surface } from '../../theme.css';

/** A tappable list row, flat until hovered */
export const row = style({
	display: 'flex',
	alignItems: 'center',
	gap: 'var(--mantine-spacing-sm)',
	width: '100%',
	minHeight: 56,
	padding: '6px var(--mantine-spacing-xs)',
	borderRadius: 'var(--mantine-radius-md)',
	color: 'inherit',
	textDecoration: 'none',
	cursor: 'pointer',
	userSelect: 'none',
	WebkitUserSelect: 'none',
	':hover': { backgroundColor: hover },
	selectors: {
		'&:active': { backgroundColor: hover },
		'&[data-dragging]': { backgroundColor: surface },
		'&[data-selected]': { backgroundColor: 'var(--mantine-primary-color-light)' },
		// Offline and not on the device
		'&[data-unavailable]': { opacity: 0.4, cursor: 'default' },
	},
});

/** Stays at the top of the list while picking songs */
export const selectionBar = style({
	position: 'sticky',
	top: 0,
	zIndex: 2,
	display: 'flex',
	alignItems: 'center',
	gap: 'var(--mantine-spacing-xs)',
	padding: '4px 0',
	marginBottom: 4,
	backgroundColor: 'var(--mantine-color-body)',
	borderBottom: `1px solid ${line}`,
});

/** A row that can be swiped aside, showing what letting go does */
export const swipe = style({
	position: 'relative',
	overflow: 'hidden',
	borderRadius: 'var(--mantine-radius-md)',
	// Sideways is ours, up and down still scroll
	touchAction: 'pan-y',
	WebkitTouchCallout: 'none',
});

export const swipeReveal = style({
	position: 'absolute',
	inset: 0,
	display: 'flex',
	alignItems: 'center',
	paddingLeft: 'var(--mantine-spacing-lg)',
	backgroundColor: 'var(--mantine-primary-color-light)',
	color: 'var(--mantine-primary-color-light-color)',
	transition: 'background-color 150ms, color 150ms',
	selectors: {
		[`${swipe}[data-armed] &`]: {
			backgroundColor: 'var(--mantine-primary-color-filled)',
			color: 'var(--mantine-color-white)',
		},
	},
});

export const swipeContent = style({
	position: 'relative',
	backgroundColor: 'var(--mantine-color-body)',
});

export const playing = style({
	color: 'var(--mantine-primary-color-filled)',
});

/** Fills the width with equal columns, two at least on phones */
export const grid = style({
	display: 'grid',
	gridTemplateColumns: 'repeat(auto-fill, minmax(150px, 1fr))',
	gap: 'var(--mantine-spacing-md)',
	'@media': {
		'screen and (max-width: 600px)': {
			gridTemplateColumns: 'repeat(2, minmax(0, 1fr))',
		},
	},
});

/** Sideways scrolling, edge to edge on phones */
export const shelf = style({
	display: 'grid',
	gridAutoFlow: 'column',
	gridAutoColumns: 130,
	gap: 'var(--mantine-spacing-md)',
	overflowX: 'auto',
	scrollbarWidth: 'none',
	scrollSnapType: 'x mandatory',
	margin: '0 calc(var(--mantine-spacing-md) * -1)',
	padding: '0 var(--mantine-spacing-md)',
	scrollPaddingLeft: 'var(--mantine-spacing-md)',
	'::-webkit-scrollbar': { display: 'none' },
});

export const shelfItem = style({
	scrollSnapAlign: 'start',
	color: 'inherit',
	textDecoration: 'none',
	minWidth: 0,
});

/** A filled tile, e.g. a playlist */
export const tile = style({
	display: 'flex',
	flexDirection: 'column',
	justifyContent: 'flex-end',
	aspectRatio: '1',
	padding: 'var(--mantine-spacing-sm)',
	borderRadius: 'var(--mantine-radius-md)',
	backgroundColor: surface,
	color: 'inherit',
	textDecoration: 'none',
	':hover': { backgroundColor: hover },
});

/** A plain entry in a list, split from the next by a line */
export const item = style({
	padding: 'var(--mantine-spacing-sm) 0',
	borderBottom: `1px solid ${line}`,
});

/** Tabs scroll sideways instead of wrapping */
export const tabs = style({
	flexWrap: 'nowrap',
	overflowX: 'auto',
	scrollbarWidth: 'none',
	'::-webkit-scrollbar': { display: 'none' },
});
