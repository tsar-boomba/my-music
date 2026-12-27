import { Center, Loader, SegmentedControl, Stack, Table, Text } from '@mantine/core';
import useSWR from 'swr';
import { useState } from 'react';
import { apiFetcher } from '../../api';
import { StorageReads as Row } from '../../types/StorageReads';
import { formatBytes } from '../AddSongModal/uploadMusic';
import { KINDS } from './Jobs';
import { LoadError } from '../LoadError';

/** "job write_tags" as the job's name, routes as they are */
const callerLabel = (caller: string) => {
	const kind = caller.startsWith('job ') ? caller.slice(4) : null;
	return kind ? `Job: ${KINDS[kind] ?? kind}` : caller;
};

/** The days' rows added up by who read */
const totals = (rows: Row[]) => {
	const byCaller = new Map<string, Row>();
	for (const row of rows) {
		const key = `${row.source} ${row.caller}`;
		const total = byCaller.get(key);
		if (total) {
			total.requests += row.requests;
			total.bytes += row.bytes;
		} else {
			byCaller.set(key, { ...row });
		}
	}
	return [...byCaller.values()].sort((a, b) => b.bytes - a.bytes);
};

export const StorageReads = () => {
	const [days, setDays] = useState('7');
	const { data, error } = useSWR<Row[]>(`/storage-reads?days=${days}`, apiFetcher, { refreshInterval: 60000 });

	if (error && !data) {
		return <LoadError error={error} />;
	}

	const rows = data && totals(data);
	const sum = (source: string) => rows?.filter((r) => r.source === source).reduce((n, r) => n + r.bytes, 0) ?? 0;

	return (
		<Stack align='center' p='md'>
			<SegmentedControl
				value={days}
				onChange={setDays}
				data={[
					{ label: 'Today', value: '1' },
					{ label: '7 days', value: '7' },
					{ label: '30 days', value: '30' },
				]}
			/>
			{!rows ? (
				<Center>
					<Loader size='xl' />
				</Center>
			) : (
				<>
					<Text size='sm' c='dimmed' ta='center' maw={600}>
						The server read {formatBytes(sum('server'))} from storage. Clients were sent to storage for about{' '}
						{formatBytes(sum('client'))}, less what they already had cached.
					</Text>
					<Table w='auto'>
						<Table.Thead>
							<Table.Tr>
								<Table.Th>Read by</Table.Th>
								<Table.Th>For</Table.Th>
								<Table.Th>Requests</Table.Th>
								<Table.Th>Downloaded</Table.Th>
							</Table.Tr>
						</Table.Thead>
						<Table.Tbody>
							{rows.map((row) => (
								<Table.Tr key={`${row.source} ${row.caller}`}>
									<Table.Td>{row.source}</Table.Td>
									<Table.Td>{callerLabel(row.caller)}</Table.Td>
									<Table.Td>{row.requests}</Table.Td>
									<Table.Td>{formatBytes(row.bytes)}</Table.Td>
								</Table.Tr>
							))}
						</Table.Tbody>
					</Table>
				</>
			)}
		</Stack>
	);
};
