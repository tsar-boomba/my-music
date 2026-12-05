import { SegmentedControl, Stack, Switch, Text } from '@mantine/core';
import { useLeveling, usePreferOriginal } from '../../utils/usePreferOriginal';

export const Playback = () => {
	const [preferOriginal, setPreferOriginal] = usePreferOriginal();
	const [leveling, setLeveling] = useLeveling();

	return (
		<Stack align='center' p='md'>
			<Text>Play songs as</Text>
			<SegmentedControl
				value={preferOriginal ? 'original' : 'opus'}
				onChange={(v) => setPreferOriginal(v === 'original')}
				data={[
					{ value: 'opus', label: 'Opus' },
					{ value: 'original', label: 'Original' },
				]}
			/>
			<Text size='sm' c='dimmed'>
				Opus is smaller, originals are lossless when uploaded that way. Applies from the next song.
			</Text>
			<Switch
				mt='md'
				label='Level loudness'
				description="Songs play at about the same volume. An album's songs keep their volume relative to each other"
				checked={leveling}
				onChange={(e) => setLeveling(e.currentTarget.checked)}
			/>
		</Stack>
	);
};
