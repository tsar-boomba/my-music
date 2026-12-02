import { useLocalStorage } from '@mantine/hooks';

/** Play original files instead of their Opus transcodes */
export const usePreferOriginal = () =>
	useLocalStorage<boolean>({ key: 'playback.preferOriginal', defaultValue: false });
