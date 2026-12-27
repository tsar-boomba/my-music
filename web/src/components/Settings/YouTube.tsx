import { Button, FileButton, Group, Stack, Text, Textarea, Title } from '@mantine/core';
import { useState } from 'react';
import useSWR from 'swr';
import { apiFetcher, apiSend } from '../../api';
import { Site } from '../../types/Site';
import { YtDlpStatus } from '../../types/YtDlpStatus';
import { LoadError } from '../LoadError';

const SITES = {
	youtube: {
		title: 'YouTube',
		none: 'No cookies, YouTube may ask to sign in',
		about: 'Only used when YouTube asks to sign in. Export them in Netscape cookies.txt format, ideally from a throwaway account',
	},
	soundcloud: {
		title: 'SoundCloud',
		none: 'No cookies, songs come in the quality guests get',
		about: 'Used for every SoundCloud import, a paid account gets better quality where there is any. Export them in Netscape cookies.txt format',
	},
};

/** yt-dlp's version and cookies, both change without a restart */
export const YouTube = () => (
	<>
		<SiteCookies site='youtube' />
		<SiteCookies site='soundcloud' />
	</>
);

const SiteCookies = ({ site }: { site: Site }) => {
	const { data, error, mutate } = useSWR<YtDlpStatus>('/yt-dlp', apiFetcher);
	const [busy, setBusy] = useState<'update' | 'cookies' | null>(null);
	const [actionError, setActionError] = useState<string | null>(null);
	const [pasted, setPasted] = useState('');

	const run = (kind: 'update' | 'cookies', action: () => Promise<YtDlpStatus>) => async () => {
		setBusy(kind);
		setActionError(null);
		try {
			await mutate(await action(), { revalidate: false });
		} catch (e) {
			setActionError(e instanceof Error ? e.message : String(e));
		} finally {
			setBusy(null);
		}
	};

	const sendCookies = (text: string) => apiSend<YtDlpStatus>('/yt-dlp/cookies', 'PUT', { cookies: text, site });
	const setCookies = (file: File | null) => {
		if (!file) return;
		run('cookies', async () => sendCookies(await file.text()))();
	};
	const savePasted = run('cookies', async () => {
		const status = await sendCookies(pasted);
		setPasted('');
		return status;
	});

	if (error && !data) return <LoadError error={error} />;

	const cookies = site === 'youtube' ? data?.cookies : data?.soundcloudCookies;
	const cookiesText = !data
		? 'Loading…'
		: !cookies
			? SITES[site].none
			: `${cookies.fromSettings ? 'Uploaded here' : "From the config's cookies file"}, updated ${new Date(cookies.updatedAtMs).toLocaleString()}`;

	return (
		<Stack gap='xs'>
			<Title order={4}>{SITES[site].title}</Title>
			{site === 'youtube' && (
				<>
					<Group justify='space-between'>
						<Text size='sm'>yt-dlp {data ? (data.version ?? "isn't working") : '…'}</Text>
						<Button
							size='xs'
							variant='light' color='gray'
							loading={busy === 'update'}
							onClick={run('update', () => apiSend<YtDlpStatus>('/yt-dlp/update', 'POST'))}
						>
							Update
						</Button>
					</Group>
					<Text size='sm' c='dimmed'>
						Downloads from here and SoundCloud break when the sites change, updating usually fixes them
					</Text>
				</>
			)}
			<Group justify='space-between'>
				<Text size='sm'>{cookiesText}</Text>
				<Group gap='xs'>
					{cookies?.fromSettings && (
						<Button
							size='xs'
							variant='light'
							color='red'
							disabled={!!busy}
							onClick={run('cookies', () => apiSend<YtDlpStatus>(`/yt-dlp/cookies?site=${site}`, 'DELETE'))}
						>
							Remove
						</Button>
					)}
					<FileButton onChange={setCookies} accept='.txt,text/plain'>
						{(props) => (
							<Button {...props} size='xs' variant='light' color='gray' loading={busy === 'cookies'}>
								Upload cookies.txt
							</Button>
						)}
					</FileButton>
				</Group>
			</Group>
			<Textarea
				placeholder='Or paste cookies.txt here'
				autosize
				minRows={2}
				maxRows={6}
				disabled={!!busy}
				value={pasted}
				onChange={(e) => setPasted(e.currentTarget.value)}
				styles={{ input: { fontFamily: 'var(--mantine-font-family-monospace)' } }}
			/>
			{pasted.trim() && (
				<Button size='xs' variant='light' color='gray' loading={busy === 'cookies'} onClick={savePasted}>
					Save pasted cookies
				</Button>
			)}
			<Text size='sm' c='dimmed'>
				{SITES[site].about}
			</Text>
			{actionError && (
				<Text size='sm' c='red'>
					{actionError}
				</Text>
			)}
		</Stack>
	);
};
