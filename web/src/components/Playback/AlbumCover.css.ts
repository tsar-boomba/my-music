import { style } from '@vanilla-extract/css';
import { surface } from '../../theme.css';

export const cover = style({
	position: 'relative',
	flexShrink: 0,
	maxWidth: '100%',
	aspectRatio: '1',
	overflow: 'hidden',
	borderRadius: 'var(--mantine-radius-md)',
	backgroundColor: surface,
	display: 'flex',
	alignItems: 'center',
	justifyContent: 'center',
	// Square until the cover's in, then its own shape so nothing's cropped
	selectors: {
		'&[data-loaded]': { aspectRatio: 'auto' },
	},
});

export const placeholder = style({
	width: '30%',
	height: '30%',
	maxWidth: 48,
	maxHeight: 48,
	color: 'var(--mantine-color-dimmed)',
});

export const image = style({
	position: 'absolute',
	inset: 0,
	width: '100%',
	height: '100%',
	opacity: 0,
	transition: 'opacity 150ms',
	selectors: {
		'&[data-loaded]': { position: 'static', display: 'block', height: 'auto', opacity: 1 },
	},
});
