import { Center, Loader, Stack } from '@mantine/core';
import { useLibrary } from '../utils/maps';
import { AlbumGrid } from '../components/Library/AlbumGrid';

export const Albums = () => {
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

	const albums = [...library.albums.values()].sort((a, b) => a.title.localeCompare(b.title));
	return (
		<Stack p='md'>
			<AlbumGrid albums={albums} />
		</Stack>
	);
};
