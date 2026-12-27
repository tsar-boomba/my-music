import { Button, Group, List, Stack, Text } from '@mantine/core';
import { AlbumCard } from './AlbumCard';
import { ProgressBar, formatMb, statusText } from './parts';
import { AddSongs } from './useAddSongs';

export const ReviewStep = ({ add }: { add: AddSongs }) => {
	const { drafts, groups, skipped, playlists, commitProgress, error, loading, cancel, submit } = add;
	return (
		<Stack align='stretch'>
			{!!playlists.length && (
				<Text size='sm' c='dimmed'>
					Also goes in {playlists.length === 1 ? 'the playlist' : 'the playlists'} {playlists.join(', ')}
				</Text>
			)}
			{groups.map((group) => (
				<AlbumCard key={group} add={add} group={group} />
			))}
			{!!skipped.length && (
				<List size='sm' c='dimmed'>
					{skipped.map((f) => (
						<List.Item key={f.id}>
							{f.name} - {statusText(f)}
						</List.Item>
					))}
				</List>
			)}
			{commitProgress && (
				<ProgressBar
					label={`Saving ${commitProgress.filesDone} / ${commitProgress.filesTotal} songs · ${formatMb(commitProgress.bytesDone)} / ${formatMb(commitProgress.bytesTotal)} MB`}
					value={commitProgress.bytesTotal ? (commitProgress.bytesDone / commitProgress.bytesTotal) * 100 : 0}
				/>
			)}
			{commitProgress && (
				<Text size='sm' c='dimmed'>
					This keeps going on the server if you close this
				</Text>
			)}
			{error && <Text c='red'>{error}</Text>}
			<Group justify='center'>
				<Button variant='light' color='gray' disabled={loading} onClick={cancel}>
					Cancel
				</Button>
				<Button loading={loading} onClick={submit}>
					Add {drafts.filter((d) => d.include).length} Songs
				</Button>
			</Group>
		</Stack>
	);
};
