import { Center, Loader, Stack } from '@mantine/core';
import { PageHeader } from '../components/Library/PageHeader';
import { useParams } from 'react-router';
import { useLibrary } from '../utils/maps';
import { Tag } from '../components/Tag';
import { TrackList } from '../components/Library/TrackList';
import { LoadError } from '../components/LoadError';

export const TagPage = () => {
	const { id } = useParams();
	const { library, error } = useLibrary();

	if (error) {
		return <LoadError error={error} />;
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
		<Stack p='md' gap='lg'>
			<PageHeader title={<Tag tag={tag} size='xl' />} subtitle={`${tracks.length} songs`} />
			<TrackList tracks={tracks} />
		</Stack>
	);
};
