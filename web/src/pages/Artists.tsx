import { Center, Group, Loader, Paper, Stack, Text, UnstyledButton } from '@mantine/core';
import { useNavigate } from 'react-router';
import { useLibrary } from '../utils/maps';

export const Artists = () => {
	const { library, error } = useLibrary();
	const navigate = useNavigate();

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

	const counts = new Map<number, number>();
	for (const track of library.tracksArray) {
		for (const id of track.artistIds) counts.set(id, (counts.get(id) ?? 0) + 1);
	}
	const artists = [...library.artists.values()].sort((a, b) => a.name.localeCompare(b.name));

	return (
		<Stack p='md' gap='xs'>
			{artists.map((artist) => (
				<UnstyledButton key={artist.id} onClick={() => navigate(`/artists/${artist.id}`)}>
					<Paper withBorder shadow='sm' p='sm'>
						<Group justify='space-between' wrap='nowrap'>
							<Text>{artist.name}</Text>
							<Text c='dimmed'>{counts.get(artist.id) ?? 0} songs</Text>
						</Group>
					</Paper>
				</UnstyledButton>
			))}
		</Stack>
	);
};
