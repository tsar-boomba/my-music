import useSWR from 'swr';
import { apiFetcher } from '../../api';
import { Asset } from '../../types/Asset';
import { Box, Center, Loader, Stack, Text } from '@mantine/core';
import * as classes from '../Library/Library.css';
import { LoadError } from '../LoadError';

export const Sources = () => {
	const { data: sources, error } = useSWR<Asset[]>('/assets', apiFetcher);

	if (error && !sources) {
		return <LoadError error={error} />;
	}

	if (!sources) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	return (
		<Stack gap={0} py='md'>
			{sources.map((source) => (
				<Box key={source.id} className={classes.item}>
					<Text fw={600} style={{ overflowWrap: 'anywhere' }}>
						{source.path}
					</Text>
					<Text size='sm' c='dimmed'>
						Stored in {source.storageBackendName}
					</Text>
				</Box>
			))}
		</Stack>
	);
};
