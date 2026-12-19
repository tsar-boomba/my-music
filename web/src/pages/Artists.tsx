import { Avatar, Box, Center, Loader, Stack, Text } from '@mantine/core';
import { Link } from 'react-router';
import { TbChevronRight } from 'react-icons/tb';
import { useLibrary } from '../utils/maps';
import { useOfflineShown } from '../utils/downloads';
import * as classes from '../components/Library/Library.css';
import { LoadError } from '../components/LoadError';

export const Artists = () => {
	const { library, error } = useLibrary();
	const offline = useOfflineShown();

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

	const counts = new Map<number, number>();
	for (const track of library.tracksArray) {
		for (const id of track.artistIds) counts.set(id, (counts.get(id) ?? 0) + 1);
	}
	const artists = [...library.artists.values()]
		.filter((a) => !offline || offline.artists.has(a.id))
		.sort((a, b) => a.name.localeCompare(b.name));

	return (
		<Stack p='md' gap={0}>
			{artists.map((artist) => (
				<Link key={artist.id} to={`/artists/${artist.id}`} className={classes.row}>
					<Avatar name={artist.name} color='initials' radius='xl' />
					<Box flex={1} miw={0}>
						<Text truncate>{artist.name}</Text>
						<Text size='sm' c='dimmed'>
							{counts.get(artist.id) ?? 0} songs
						</Text>
					</Box>
					<Text c='dimmed' display='flex'>
						<TbChevronRight />
					</Text>
				</Link>
			))}
		</Stack>
	);
};
