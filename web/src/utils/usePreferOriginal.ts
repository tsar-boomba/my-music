import { useLocalStorage } from '@mantine/hooks';

/** Play original files instead of their Opus transcodes */
export const usePreferOriginal = () =>
	useLocalStorage<boolean>({ key: 'playback.preferOriginal', defaultValue: false });

/** Songs play at about the same loudness, albums as a whole */
export const useLeveling = () => useLocalStorage<boolean>({ key: 'playback.leveling', defaultValue: true });
