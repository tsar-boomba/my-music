import { Center, Group, Loader, Stack, Text } from '@mantine/core';
import { useParams } from 'react-router';
import { useLibrary } from '../utils/maps';
import { Tag } from '../components/Tag';
import { TrackList } from '../components/Library/TrackList';

export const TagPage = () => {
	const { id } = useParams();
	const { library, error } = useLibrary();

	if (error) {
		return error.toString();
	}

	if (!library) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	const tag = library.tags.get(Number(id));
	if (!tag) {
		return <Center>Tag not found</Center>;
	}

	const tracks = library.tracksArray
		.filter((t) => t.tagIds.includes(tag.id))
		.sort((a, b) => a.title.localeCompare(b.title));

	return (
		<Stack p='md'>
			<Group>
				<Tag tag={tag} size='xl' />
				<Text c='dimmed'>{tracks.length} songs</Text>
			</Group>
			<TrackList tracks={tracks} />
		</Stack>
	);
};
