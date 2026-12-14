import { style } from '@vanilla-extract/css';
import { hover, line } from '../../theme.css';

export const SIDEBAR_WIDTH = 220;

export const desktop = style({
	display: 'grid',
	gridTemplateColumns: `${SIDEBAR_WIDTH}px 1fr`,
	gridTemplateRows: '1fr auto',
	height: '100dvh',
});

export const sidebar = style({
	display: 'flex',
	flexDirection: 'column',
	gap: 2,
	padding: 'var(--mantine-spacing-md) var(--mantine-spacing-sm)',
	borderRight: `1px solid ${line}`,
	overflowY: 'auto',
});

export const brand = style({
	fontSize: 22,
	fontWeight: 800,
	letterSpacing: '-0.02em',
	padding: '0 var(--mantine-spacing-sm) var(--mantine-spacing-md)',
	color: 'var(--mantine-color-text)',
	textDecoration: 'none',
});

export const navLink = style({
	display: 'flex',
	alignItems: 'center',
	gap: 'var(--mantine-spacing-sm)',
	padding: '8px var(--mantine-spacing-sm)',
	borderRadius: 'var(--mantine-radius-md)',
	color: 'var(--mantine-color-dimmed)',
	fontSize: 'var(--mantine-font-size-sm)',
	fontWeight: 600,
	textDecoration: 'none',
	':hover': { backgroundColor: hover, color: 'var(--mantine-color-text)' },
	selectors: {
		'&[data-active]': {
			backgroundColor: 'var(--mantine-primary-color-light)',
			color: 'var(--mantine-primary-color-light-color)',
		},
	},
});

export const main = style({
	overflowY: 'auto',
	minWidth: 0,
});

/** Page content keeps a readable width on wide screens */
export const content = style({
	maxWidth: 1200,
	margin: '0 auto',
});

export const playerRow = style({
	gridColumn: '1 / -1',
	borderTop: `1px solid ${line}`,
});

// Phones: only the middle scrolls, iOS loses track of bars stuck to a scrolling page
export const mobile = style({
	display: 'flex',
	flexDirection: 'column',
	height: '100dvh',
	// The page slides aside when swiped back
	overflowX: 'clip',
});

export const topBar = style({
	zIndex: 3,
	display: 'flex',
	alignItems: 'center',
	gap: 4,
	height: 'calc(48px + env(safe-area-inset-top))',
	padding: 'env(safe-area-inset-top) 6px 0',
	backgroundColor: 'var(--mantine-color-body)',
	borderBottom: `1px solid ${line}`,
});

export const topTitle = style({
	flex: 1,
	minWidth: 0,
	fontSize: 17,
	fontWeight: 700,
	whiteSpace: 'nowrap',
	overflow: 'hidden',
	textOverflow: 'ellipsis',
	paddingLeft: 6,
});

export const mobileMain = style({
	flex: 1,
	minHeight: 0,
	overflowY: 'auto',
	overscrollBehaviorY: 'contain',
	paddingLeft: 'env(safe-area-inset-left)',
	paddingRight: 'env(safe-area-inset-right)',
});

export const bottom = style({
	zIndex: 3,
	backgroundColor: 'var(--mantine-color-body)',
	borderTop: `1px solid ${line}`,
	paddingBottom: 'env(safe-area-inset-bottom)',
});

export const tabs = style({
	display: 'flex',
});

export const tab = style({
	flex: 1,
	display: 'flex',
	flexDirection: 'column',
	alignItems: 'center',
	gap: 2,
	padding: '8px 0 6px',
	fontSize: 11,
	fontWeight: 600,
	color: 'var(--mantine-color-dimmed)',
	textDecoration: 'none',
	selectors: {
		'&[data-active]': { color: 'var(--mantine-primary-color-filled)' },
	},
});

export const tabIcon = style({
	fontSize: 22,
	display: 'flex',
});
