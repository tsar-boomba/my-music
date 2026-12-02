import { SegmentedControl, Stack, Text } from '@mantine/core';
import { usePreferOriginal } from '../../utils/usePreferOriginal';

export const Playback = () => {
	const [preferOriginal, setPreferOriginal] = usePreferOriginal();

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
		</Stack>
	);
};
