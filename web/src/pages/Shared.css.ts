import { style } from '@vanilla-extract/css';
import { line } from '../theme.css';

export const page = style({
	height: '100dvh',
	display: 'flex',
	flexDirection: 'column',
});

export const content = style({
	flex: 1,
	minHeight: 0,
	overflowY: 'auto',
	paddingTop: 'env(safe-area-inset-top)',
});

/** Long playlists only draw the rows on screen */
export const row = style({
	contentVisibility: 'auto',
	containIntrinsicSize: 'auto 56px',
});

export const bar = style({
	borderTop: `1px solid ${line}`,
	padding: '8px var(--mantine-spacing-md) calc(8px + env(safe-area-inset-bottom))',
});
