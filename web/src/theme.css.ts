import { globalStyle, style } from '@vanilla-extract/css';

// Same as MOBILE_WIDTH
const PHONE = 'screen and (max-width: 600px)';

/** A light fill that stands in for a border */
export const surface = 'light-dark(var(--mantine-color-gray-1), var(--mantine-color-dark-6))';
export const hover = 'light-dark(var(--mantine-color-gray-0), var(--mantine-color-dark-6))';
export const surfaceHover = 'light-dark(var(--mantine-color-gray-2), var(--mantine-color-dark-5))';
export const line = 'light-dark(var(--mantine-color-gray-2), var(--mantine-color-dark-5))';

globalStyle('body', {
	WebkitTapHighlightColor: 'transparent',
	overscrollBehaviorY: 'none',
});

globalStyle('.mantine-Menu-dropdown, .mantine-Popover-dropdown, .mantine-Combobox-dropdown', {
	borderColor: line,
});

// Phones get modals as sheets from the bottom
export const modalInner = style({
	'@media': {
		[PHONE]: {
			alignItems: 'flex-end !important',
			padding: '0 !important',
		},
	},
});

export const modalContent = style({
	'@media': {
		[PHONE]: {
			flexBasis: '100% !important',
			maxHeight: '92dvh !important',
			borderBottomLeftRadius: '0 !important',
			borderBottomRightRadius: '0 !important',
			paddingBottom: 'env(safe-area-inset-bottom)',
		},
	},
});
