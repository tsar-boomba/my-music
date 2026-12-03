import { Box, Button, Center, Code, Group, Loader, Stack, Table, Text } from '@mantine/core';
import * as classes from '../Library/Library.css';
import useSWR from 'swr';
import { useState } from 'react';
import { apiFetcher, apiSend } from '../../api';
import { JobsStatus } from '../../types/JobsStatus';

export const Jobs = () => {
	const { data, error, mutate } = useSWR<JobsStatus>('/jobs', apiFetcher, { refreshInterval: 3000 });
	const [running, setRunning] = useState(false);

	if (error) {
		return error.toString();
	}

	if (!data) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	const run = (path: string) => async () => {
		setRunning(true);
		try {
			await apiSend(path, 'POST');
			await mutate();
		} catch (e) {
			console.error(e);
		} finally {
			setRunning(false);
		}
	};

	return (
		<Stack align='center' p='md'>
			<Group>
				<Button loading={running} onClick={run('/jobs/backfill')}>
					Backfill
				</Button>
				<Button loading={running} variant='light' color='gray' disabled={!data.failed.length} onClick={run('/jobs/retry-failed')}>
					Retry Failed
				</Button>
			</Group>
			<Table w='auto'>
				<Table.Thead>
					<Table.Tr>
						<Table.Th>Job</Table.Th>
						<Table.Th>Status</Table.Th>
						<Table.Th>Count</Table.Th>
					</Table.Tr>
				</Table.Thead>
				<Table.Tbody>
					{data.counts.map(({ kind, status, count }) => (
						<Table.Tr key={`${kind}-${status}`}>
							<Table.Td>{kind}</Table.Td>
							<Table.Td>{status}</Table.Td>
							<Table.Td>{count}</Table.Td>
						</Table.Tr>
					))}
				</Table.Tbody>
			</Table>
			{data.failed.map((job) => (
				<Box key={job.id} className={classes.item} w='100%' maw={800}>
					<Text fw={700}>
						{job.kind} #{job.id} after {job.attempts} attempts
					</Text>
					<Text size='sm' c='dimmed'>
						{job.payload}
					</Text>
					{job.error && (
						<Code block mt='xs'>
							{job.error}
						</Code>
					)}
				</Box>
			))}
		</Stack>
	);
};
