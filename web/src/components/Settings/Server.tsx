import { Button, Center, Loader, NumberInput, Stack, Switch, Text, TextInput, Title } from '@mantine/core';
import { useEffect, useState } from 'react';
import useSWR, { mutate } from 'swr';
import { apiFetcher, apiSend } from '../../api';
import { ServerSettings } from '../../types/ServerSettings';
import { YouTube } from './YouTube';
import { KINDS } from './Jobs';
import { JobLimits } from '../../types/JobLimits';
import { LoadError } from '../LoadError';

/** By the jobs table's kind */
const LIMITS: [keyof JobLimits, string][] = [
	['probe', 'probe'],
	['transcode', 'transcode'],
	['leanCopy', 'lean_copy'],
	['writeTags', 'write_tags'],
	['trackCover', 'track_cover'],
	['coverVariants', 'cover_variants'],
	['migrateCopy', 'migrate_copy'],
	['deleteBlob', 'delete_blob'],
	['loudness', 'loudness'],
];

export const Server = () => {
	const { data, error } = useSWR<ServerSettings>('/settings', apiFetcher);
	const [form, setForm] = useState<ServerSettings | null>(null);
	const [saving, setSaving] = useState(false);
	const [saveError, setSaveError] = useState<string | null>(null);

	useEffect(() => {
		if (data) setForm(data);
	}, [data]);

	if (error && !data) {
		return <LoadError error={error} />;
	}

	if (!form) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	const radio = form.radio;
	const setRadio = (change: Partial<ServerSettings['radio']>) => setForm({ ...form, radio: { ...radio, ...change } });
	const setTranscode = (change: Partial<ServerSettings['transcode']>) =>
		setForm({ ...form, transcode: { ...form.transcode, ...change } });

	const save = async () => {
		setSaving(true);
		setSaveError(null);
		try {
			await mutate('/settings', await apiSend<ServerSettings>('/settings', 'PUT', form), { revalidate: false });
			// Playlists show their station path
			await mutate('/playlists');
		} catch (e) {
			setSaveError(e instanceof Error ? e.message : String(e));
		} finally {
			setSaving(false);
		}
	};

	return (
		<Stack p='md' maw={480}>
			<Title order={4}>Radio</Title>
			<Switch
				label='Broadcast the library on moq-radio'
				description='A station for everything, each tag, and playlists that turn theirs on'
				checked={radio.enabled}
				onChange={(e) => setRadio({ enabled: e.currentTarget.checked })}
			/>
			<TextInput
				label='Relay'
				placeholder='https://cdn.moq.dev/anon'
				disabled={!radio.enabled}
				value={radio.relay}
				onChange={(e) => setRadio({ relay: e.currentTarget.value })}
			/>
			<TextInput
				label='Path'
				disabled={!radio.enabled}
				value={radio.path}
				onChange={(e) => setRadio({ path: e.currentTarget.value })}
			/>
			<TextInput
				label='Name'
				disabled={!radio.enabled}
				value={radio.name}
				onChange={(e) => setRadio({ name: e.currentTarget.value })}
			/>

			<Title order={4}>Transcoding</Title>
			<NumberInput
				label='Opus bitrate (kbps)'
				description='Songs already transcoded change when you run Backfill in Jobs'
				min={6}
				max={510}
				value={form.transcode.opusBitrateKbps}
				onChange={(v) => setTranscode({ opusBitrateKbps: Number(v) || 0 })}
			/>

			<Title order={4}>Jobs at once</Title>
			<Text size='sm' c='dimmed'>
				Ones that upload whole originals, like writing tags, share the link to storage
			</Text>
			{LIMITS.map(([key, kind]) => (
				<NumberInput
					key={key}
					label={KINDS[kind]}
					min={1}
					max={64}
					value={form.jobs[key]}
					onChange={(v) => setForm({ ...form, jobs: { ...form.jobs, [key]: Number(v) || 0 } })}
				/>
			))}

			<Title order={4}>Files kept on disk</Title>
			<NumberInput
				label='Limit (GB)'
				description='Saves downloading them from storage again. New uploads can go over until their jobs are done, 0 keeps only those'
				min={0}
				value={form.fileCacheGb}
				onChange={(v) => setForm({ ...form, fileCacheGb: Number(v) || 0 })}
			/>

			<Title order={4}>Big downloads</Title>
			<NumberInput
				label='Ask first over (GB)'
				description='Work on songs already in the library that would download more than this from storage waits in Jobs until you run it'
				min={0}
				value={form.askBeforeGb}
				onChange={(v) => setForm({ ...form, askBeforeGb: Number(v) || 0 })}
			/>

			<Title order={4}>Tags</Title>
			<Switch
				label='Write tags into original files'
				description='Transcodes always get them. Either way, edits only reach files the server still has on disk, it never downloads a song to tag it'
				checked={form.writeTagsToOriginals}
				onChange={(e) => setForm({ ...form, writeTagsToOriginals: e.currentTarget.checked })}
			/>

			<Button onClick={save} loading={saving} disabled={JSON.stringify(form) === JSON.stringify(data)}>
				Save
			</Button>
			{saveError && (
				<Text size='sm' c='red'>
					{saveError}
				</Text>
			)}

			<YouTube />
		</Stack>
	);
};
