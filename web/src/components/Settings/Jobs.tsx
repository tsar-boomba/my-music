import { showError } from '../../utils/showError';
import { Box, Button, Center, Code, Group, Loader, Stack, Table, Text } from '@mantine/core';
import * as classes from '../Library/Library.css';
import useSWR from 'swr';
import { useState } from 'react';
import { apiFetcher, apiSend } from '../../api';
import { JobsStatus } from '../../types/JobsStatus';
import { JobProblem } from '../../types/JobProblem';
import { LoadError } from '../LoadError';
import { formatBytes } from '../AddSongModal/uploadMusic';

export const KINDS: Record<string, string> = {
	probe: 'Reading song details',
	transcode: 'Making the Opus copy',
	lean_copy: 'Making the lean copy',
	write_tags: 'Writing tags',
	cover_variants: 'Resizing the cover',
	track_cover: 'Finding the song cover',
	migrate_copy: 'Copying to storage',
	delete_blob: 'Deleting a file',
	loudness: 'Measuring loudness',
};

const kindLabel = (kind: string) => KINDS[kind] ?? kind;

/** "failed after 5 tries", "try 2 failed, again at 3:04 PM" */
const statusText = (job: JobProblem) => {
	if (job.status === 'failed') return `failed after ${job.attempts} ${job.attempts === 1 ? 'try' : 'tries'}`;
	const at = new Date(`${job.runAfter.replace(' ', 'T')}Z`);
	return `try ${job.attempts} failed, again at ${at.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}`;
};

export const Jobs = () => {
	const { data, error, mutate } = useSWR<JobsStatus>('/jobs', apiFetcher, { refreshInterval: 3000 });
	const [running, setRunning] = useState<string | null>(null);

	if (error && !data) {
		return <LoadError error={error} />;
	}

	if (!data) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	const run = (path: string) => async () => {
		setRunning(path);
		try {
			await apiSend(path, 'POST');
			await mutate();
		} catch (e) {
			showError(e);
		} finally {
			setRunning(null);
		}
	};

	return (
		<Stack align='center' p='md'>
			<Group>
				<Button loading={running === '/jobs/backfill'} onClick={run('/jobs/backfill')}>
					Backfill
				</Button>
				<Button
					loading={running === '/jobs/retry-failed'}
					variant='light'
					color='gray'
					disabled={!data.problems.length}
					onClick={run('/jobs/retry-failed')}
				>
					Retry All
				</Button>
			</Group>
			{data.held.length > 0 && (
				<Box className={classes.item} w='100%' maw={800}>
					<Group justify='space-between' wrap='nowrap' align='start'>
						<Stack gap={2} miw={0}>
							<Text fw={700}>
								Waiting for you, downloads up to {formatBytes(data.held.reduce((sum, h) => sum + h.bytes, 0))}{' '}
								from storage
							</Text>
							{data.held.map((h) => (
								<Text key={h.kind} size='sm' c='dimmed'>
									{kindLabel(h.kind)}: {h.count}, {formatBytes(h.bytes)}
								</Text>
							))}
						</Stack>
						<Button
							size='xs'
							variant='light'
							loading={running === '/jobs/run-held'}
							onClick={run('/jobs/run-held')}
						>
							Run
						</Button>
					</Group>
				</Box>
			)}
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
							<Table.Td>{kindLabel(kind)}</Table.Td>
							<Table.Td>{status}</Table.Td>
							<Table.Td>{count}</Table.Td>
						</Table.Tr>
					))}
				</Table.Tbody>
			</Table>
			{data.problems.map((job) => (
				<Box key={job.id} className={classes.item} w='100%' maw={800}>
					<Group justify='space-between' wrap='nowrap' align='start'>
						<Stack gap={2} miw={0}>
							<Text fw={700} truncate>
								{job.subject ?? kindLabel(job.kind)}
							</Text>
							<Text size='sm' c={job.status === 'failed' ? 'red' : 'dimmed'}>
								{job.subject && `${kindLabel(job.kind)}, `}
								{statusText(job)}
							</Text>
						</Stack>
						<Button
							size='xs'
							variant='light'
							loading={running === `/jobs/${job.id}/retry`}
							onClick={run(`/jobs/${job.id}/retry`)}
						>
							Retry
						</Button>
					</Group>
					<Code block mt='xs' style={{ whiteSpace: 'pre-wrap' }}>
						{job.error}
					</Code>
				</Box>
			))}
		</Stack>
	);
};
