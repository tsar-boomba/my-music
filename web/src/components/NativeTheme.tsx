import { useComputedColorScheme } from '@mantine/core';
import { useEffect } from 'react';
import { IN_APP } from '../inApp';
import { commands } from '../player/bindings';

/** In the app, the window's title bar follows light or dark mode */
export const NativeTheme = () => {
	const scheme = useComputedColorScheme('light');
	useEffect(() => {
		if (IN_APP) commands.setTheme(scheme === 'dark').catch(console.error);
	}, [scheme]);
	return null;
};
