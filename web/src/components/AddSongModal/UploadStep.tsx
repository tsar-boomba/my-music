import { Button, Group, List, Progress, SegmentedControl, Stack, Text, Textarea } from '@mantine/core';
import { TbDisc, TbUpload, TbX, TbMusic } from 'react-icons/tb';
import { Dropzone as MantineDropzone, DropzoneProps, FileWithPath } from '@mantine/dropzone';
import { Dispatch, SetStateAction, useEffect, useState } from 'react';
import { closeAllModals } from '@mantine/modals';
import { useNavigate } from 'react-router';
import { NATIVE_CD } from '../../inApp';
import { commitPercent, commitText, sessionProgress, uploadTitle } from './uploadMusic';
import { ProgressBar, formatMb, statusText } from './parts';
import { AddSongs } from './useAddSongs';

const ACCEPTED_MIME_TYPES = [
	'audio/*',
	'image/jpeg',
	'image/png',
	'image/webp',
	'application/zip',
	'application/x-zip-compressed',
];

export const UploadStep = ({ add }: { add: AddSongs }) => {
	const {
		uploads,
		session,
		files,
		setFiles,
		ytUrl,
		setYtUrl,
		justVideo,
		setJustVideo,
		links,
		loading,
		error,
		uploadProgress,
		upload,
		resume,
		discard,
		cancel,
	} = add;
	const navigate = useNavigate();
	const [cd, setCd] = useState(false);
	useEffect(() => {
		NATIVE_CD.then(setCd);
	}, []);
	const beingAdded = uploads?.filter((u) => u.adding) ?? [];
	const waiting = uploads?.filter((u) => !u.adding) ?? [];

	return (
		<Stack align='center'>
			{!session && !!uploads?.length && (
				<Stack gap='xs' w='100%'>
					<Text fw={600}>Unfinished uploads</Text>
					{beingAdded.map(({ id, adding }) => (
						<Stack key={id} gap={4}>
							<Text size='sm' truncate>
								{adding!.title}
							</Text>
							<Text size='xs' c='dimmed'>
								{commitText(adding!)}
							</Text>
							<Progress size='sm' value={commitPercent(adding!)} />
						</Stack>
					))}
					{waiting.map((upload) => {
						const progress = sessionProgress(upload);
						return (
							<Group key={upload.id} wrap='nowrap'>
								<Stack gap={4} flex={1} miw={0}>
									<Text size='sm' truncate>
										{uploadTitle(upload)}
									</Text>
									{progress ? (
										<>
											<Text size='xs' c='dimmed'>
												{progress.label}
											</Text>
											<Progress size='sm' value={progress.percent ?? 100} animated={progress.percent == null} />
										</>
									) : upload.commitError ? (
										<Text size='xs' c='red'>
											Couldn't add: {upload.commitError}
										</Text>
									) : (
										<Text size='xs' c='dimmed'>
											{upload.files.filter((f) => f.status === 'ready').length} ready to add
										</Text>
									)}
								</Stack>
								<Button size='xs' onClick={() => resume(upload)}>
									Review
								</Button>
								<Button size='xs' variant='light' color='gray' onClick={() => discard(upload)}>
									Discard
								</Button>
							</Group>
						);
					})}
				</Stack>
			)}
			<Dropzone loading={loading} setFiles={setFiles} />
			{cd && !session && (
				<Button
					variant='light'
					color='gray'
					leftSection={<TbDisc />}
					onClick={() => {
						closeAllModals();
						navigate('/import-cd');
					}}
				>
					Import a CD
				</Button>
			)}
			{!session && !!files.length && (
				<List>
					{files.map(({ name }, i) => (
						<List.Item key={name + i}>{name}</List.Item>
					))}
				</List>
			)}
			<Textarea
				w='100%'
				label='Links'
				description='One per line. YouTube videos or playlists, a playlist becomes an album. SoundCloud songs, albums, playlists or likes, the last two become a playlist. Other links are downloaded by the server, a song or a zip of them'
				autosize
				minRows={1}
				value={ytUrl}
				disabled={loading}
				onChange={(e) => setYtUrl(e.target.value)}
			/>
			{links
				.filter((link) => link.video && link.playlist)
				.map((link) => (
					<Group key={link.text} w='100%' justify='space-between' wrap='nowrap'>
						<Text size='sm' truncate>
							{link.text}
						</Text>
						<SegmentedControl
							size='xs'
							disabled={loading}
							data={[
								{ value: 'playlist', label: 'Whole playlist' },
								{ value: 'video', label: 'Just this video' },
							]}
							value={justVideo.has(link.text) ? 'video' : 'playlist'}
							onChange={(v) =>
								setJustVideo((prev) => {
									const next = new Set(prev);
									if (v === 'video') next.add(link.text);
									else next.delete(link.text);
									return next;
								})
							}
						/>
					</Group>
				))}
			{session && (
				<Stack gap={6} w='100%'>
					{session.files.map((file) => (
						<div key={file.id}>
							<Text size='sm' truncate title={file.name}>
								{file.name}
							</Text>
							<Text size='xs' c={file.status === 'error' ? 'red' : 'dimmed'} style={{ overflowWrap: 'anywhere' }}>
								{statusText(file, uploadProgress?.files[file.id])}
							</Text>
						</div>
					))}
				</Stack>
			)}
			{session && sessionProgress(session) && (
				<Group gap='xs'>
					<Text size='sm' c='dimmed'>
						This keeps going on the server if you close this
					</Text>
					<Button size='xs' variant='light' color='gray' onClick={cancel}>
						Cancel
					</Button>
				</Group>
			)}
			{!!uploadProgress?.total && (
				<ProgressBar
					label={`Uploading ${formatMb(uploadProgress.loaded)} / ${formatMb(uploadProgress.total)} MB`}
					value={uploadProgress.total ? (uploadProgress.loaded / uploadProgress.total) * 100 : 0}
				/>
			)}
			{error && (
				<Text c='red' style={{ overflowWrap: 'anywhere' }}>
					{error}
				</Text>
			)}
			<Button disabled={!files.length && !ytUrl.trim()} loading={loading} onClick={upload}>
				Begin Upload
			</Button>
		</Stack>
	);
};

function Dropzone({
	setFiles,
	loading,
	...props
}: Partial<DropzoneProps> & {
	setFiles: Dispatch<SetStateAction<FileWithPath[]>>;
}) {
	return (
		<MantineDropzone
			onDrop={(dropped) => setFiles((prev) => [...prev, ...dropped])}
			onReject={(files) => console.log('rejected files', files)}
			accept={ACCEPTED_MIME_TYPES}
			loading={loading}
			{...props}
		>
			<Group justify='center' gap='xl' mih={220} style={{ pointerEvents: 'none' }}>
				<MantineDropzone.Accept>
					<TbUpload size={52} color='var(--mantine-color-blue-6)' />
				</MantineDropzone.Accept>
				<MantineDropzone.Reject>
					<TbX size={52} color='var(--mantine-color-red-6)' />
				</MantineDropzone.Reject>
				<MantineDropzone.Idle>
					<TbMusic size={52} color='var(--mantine-color-dimmed)' />
				</MantineDropzone.Idle>

				<div>
					<Text size='xl' inline>
						Drag music here or click to select files
					</Text>
					<Text size='sm' c='dimmed' inline mt={7}>
						Attach as many files as you like, whole albums and their cover images too, or zips of them
					</Text>
				</div>
			</Group>
		</MantineDropzone>
	);
}
