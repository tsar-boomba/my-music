import { ActionIcon, Button, Input, Modal, Notification, createTheme } from '@mantine/core';
import { themeToVars } from '@mantine/vanilla-extract';
import * as classes from './theme.css';

const grayLight = (variant?: string, color?: string) => variant === 'light' && color === 'gray';

// Flat: no shadows, surfaces told apart by fill instead of borders
export const theme = createTheme({
	primaryColor: 'orange',
	cursorType: 'pointer',
	defaultRadius: 'md',
	components: {
		// Light gray shares the surfaces' fill, Mantine's is near black in dark mode
		ActionIcon: ActionIcon.extend({
			defaultProps: { variant: 'subtle', color: 'gray' },
			vars: (_, { variant, color }) => ({
				root: grayLight(variant, color)
					? {
							'--ai-bg': classes.surface,
							'--ai-hover': classes.surfaceHover,
							'--ai-color': 'var(--mantine-color-text)',
						}
					: {},
			}),
		}),
		Button: Button.extend({
			vars: (_, { variant, color }) => ({
				root: grayLight(variant, color)
					? {
							'--button-bg': classes.surface,
							'--button-hover': classes.surfaceHover,
							'--button-color': 'var(--mantine-color-text)',
						}
					: {},
			}),
		}),
		// Long names and links wrap instead of widening it
		Notification: Notification.extend({
			styles: { title: { overflowWrap: 'anywhere' }, description: { overflowWrap: 'anywhere' } },
		}),
		Input: Input.extend({ defaultProps: { variant: 'filled' } }),
		Modal: Modal.extend({
			defaultProps: { overlayProps: { backgroundOpacity: 0.4 } },
			classNames: { inner: classes.modalInner, content: classes.modalContent },
		}),
	},
});
export const vars = themeToVars(theme);
