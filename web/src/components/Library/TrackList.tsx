import { Group, Paper, Stack, Text, UnstyledButton } from '@mantine/core';
import { usePlayback } from '../Playback';
import { LibraryTrack } from '../../types/LibraryTrack';

const formatDuration = (ms: number) => {
	const seconds = Math.round(ms / 1000);
	return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
};

/** Clicking a track plays the whole list from it */
export const TrackList = ({ tracks, numbered }: { tracks: LibraryTrack[]; numbered?: boolean }) => {
	const { startSession } = usePlayback();

	return (
		<Stack gap='xs'>
			{tracks.map((track, i) => (
				<UnstyledButton key={track.id} onClick={() => startSession({ songs: tracks, start: i })}>
					<Paper withBorder shadow='sm' p='sm'>
						<Group wrap='nowrap' justify='space-between'>
							<Group wrap='nowrap' gap='sm'>
								{numbered && (
									<Text c='dimmed' w={24} ta='right'>
										{track.trackNo ?? ''}
									</Text>
								)}
								<Text>{track.title}</Text>
							</Group>
							{track.durationMs != null && <Text c='dimmed'>{formatDuration(track.durationMs)}</Text>}
						</Group>
					</Paper>
				</UnstyledButton>
			))}
		</Stack>
	);
};
