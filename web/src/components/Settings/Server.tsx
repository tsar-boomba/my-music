import { Button, Center, Loader, NumberInput, Stack, Switch, Text, TextInput, Title } from '@mantine/core';
import { useEffect, useState } from 'react';
import useSWR, { mutate } from 'swr';
import { apiFetcher, apiSend } from '../../api';
import { ServerSettings } from '../../types/ServerSettings';
import { YouTube } from './YouTube';

export const Server = () => {
	const { data, error } = useSWR<ServerSettings>('/settings', apiFetcher);
	const [form, setForm] = useState<ServerSettings | null>(null);
	const [saving, setSaving] = useState(false);
	const [saveError, setSaveError] = useState<string | null>(null);

	useEffect(() => {
		if (data) setForm(data);
	}, [data]);

	if (error) {
		return error.toString();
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
			<NumberInput
				label='Transcodes at once'
				min={1}
				max={64}
				value={form.transcode.maxConcurrent}
				onChange={(v) => setTranscode({ maxConcurrent: Number(v) || 0 })}
			/>
			<NumberInput
				label='Other jobs at once'
				description='Reading songs, writing tags and lean copies. Mostly limited by the link to storage'
				min={1}
				max={64}
				value={form.jobsAtOnce}
				onChange={(v) => setForm({ ...form, jobsAtOnce: Number(v) || 0 })}
			/>

			<Title order={4}>Tags</Title>
			<Switch
				label='Write tags into original files'
				description='Transcodes always get them'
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
