import { LibraryTrack } from '../../types/LibraryTrack';
import { LibraryAlbum } from '../../types/LibraryAlbum';
import {
	ActionIcon,
	Badge,
	Box,
	Group,
	Menu,
	Progress,
	Stack,
	Text,
	useMantineTheme,
} from '@mantine/core';
import * as classes from './Playback.css';
import {
	TbArrowsShuffle,
	TbArrowsShuffle2,
	TbCheck,
	TbDeviceSpeaker,
	TbDeviceSpeakerOff,
	TbPlayerPause,
	TbPlayerPlay,
	TbPlayerSkipBackFilled,
	TbPlayerSkipForwardFilled,
	TbRepeat,
	TbRepeatOnce,
} from 'react-icons/tb';
import { AlbumCover } from './AlbumCover';
import { fileTypeFromMime, renditionDetails, renditionLabel } from '../../utils/rendition';
import { useViewportSize } from '@mantine/hooks';
import { MOBILE_WIDTH } from '../Layout';
import { player } from '../../player';
import type { PlayerSnapshot, SourceKind } from '../../player/bindings';

/** How often the web player reports the position, bars animate over it */
const POSITION_MS = 250;
const SOURCE_KINDS: string[] = ['original', 'opus'] satisfies SourceKind[];

const formatSeconds = (seconds: number): string => {
	const minutes = Math.floor(seconds / 60);
	return `${minutes.toFixed(0)}:${(seconds % 60).toFixed(0).padStart(2, '0')}`;
};

const clamp = (n: number, min: number, max: number): number => Math.min(Math.max(n, min), max);

type Props = {
	track: LibraryTrack;
	album: LibraryAlbum | undefined;
	snapshot: PlayerSnapshot;
};

/** Controls for whichever player is playing, web or native */
export const Playback = ({ track, album, snapshot }: Props) => {
	const theme = useMantineTheme();
	const { width } = useViewportSize();
	const { status, position, duration, buffered, volume, muted, loopMode, shuffle } = snapshot;
	const shownRendition = track.renditions.find((r) => r.kind === snapshot.source) ?? null;
	const played = {
		seconds: position,
		percent: duration ? (position / duration) * 100 : 0,
	};
	const bufferedPercent = duration ? (buffered / duration) * 100 : 0;

	if (!shownRendition) {
		return <Text>No sources to play from</Text>;
	}

	return (
		<Box className={classes.base}>
			<Stack gap='xs' align='stretch'>
				<Group wrap='nowrap' align='center'>
					<AlbumCover track={track} album={album} canOpenModal />
					<Stack gap='xs' flex='1' style={{ overflow: 'hidden' }}>
						<Group gap='xs' align='center' wrap='nowrap'>
							<Menu shadow='md' position='top-start'>
								<Menu.Target>
									<Badge
										component='button'
										variant='light'
										style={{ cursor: 'pointer', border: 'none' }}
										styles={{ label: { overflow: 'visible' } }}
									>
										{shownRendition.codec ??
											fileTypeFromMime(shownRendition.mimeType)}
									</Badge>
								</Menu.Target>
								<Menu.Dropdown>
									{[...track.renditions]
										.sort(
											(a, b) =>
												Number(b.kind === 'original') -
												Number(a.kind === 'original'),
										)
										.map((rendition) => (
											<Menu.Item
												key={rendition.assetId}
												leftSection={
													rendition.assetId === shownRendition.assetId ? (
														<TbCheck />
													) : (
														<Box w={14} />
													)
												}
												disabled={!SOURCE_KINDS.includes(rendition.kind)}
											onClick={() =>
												player.send({ type: 'setSource', kind: rendition.kind as SourceKind })
											}
											>
												{renditionLabel(rendition)}
											</Menu.Item>
										))}
								</Menu.Dropdown>
							</Menu>
							<Text
								size='lg'
								fw={600}
								ta='left'
								style={{
									whiteSpace: 'nowrap',
									overflow: 'hidden',
									textOverflow: 'ellipsis',
								}}
							>
								{track.title}
							</Text>
							{width > MOBILE_WIDTH && (
								<Text size='xs' c='dimmed' ml='auto' style={{ whiteSpace: 'nowrap' }}>
									{renditionDetails(shownRendition)}
								</Text>
							)}
						</Group>
						<Group align='center' justify='center' gap='xs'>
							<Text w={48} ta='right' c='dimmed' size='sm'>
								{formatSeconds(played.seconds)}
							</Text>
							<div style={{ flexGrow: 1 }}>
								<Progress.Root
									style={{ cursor: duration ? 'pointer' : undefined }}
									onClick={(e) => {
										if (!duration) return;
										const { x: barX, width: barWidth } =
											e.currentTarget.getBoundingClientRect();
										const posInBar = e.clientX - barX;
										const percentOfBar = clamp(posInBar / barWidth, 0, 1);
										player.send({ type: 'seek', seconds: duration * percentOfBar });
									}}
									transitionDuration={POSITION_MS}
								>
									<Progress.Section value={played.percent} />
									<Progress.Section
										value={bufferedPercent}
										color={theme.colors[theme.primaryColor][2]}
									/>
								</Progress.Root>
							</div>
							<Text w={48} ta='left' c='dimmed' size='sm'>
								{duration ? formatSeconds(duration) : '--:--'}
							</Text>
						</Group>
						<Group justify='flex-end' px='md' gap='xs'>
							<ActionIcon
								variant='subtle'
								onClick={() => player.send({ type: 'setMuted', muted: !muted })}
							>
								{!muted ? (
									<TbDeviceSpeaker size={20} />
								) : (
									<TbDeviceSpeakerOff size={20} />
								)}
							</ActionIcon>
							<Progress
								value={muted ? 0 : volume * 100}
								w='60%'
								maw={200}
								h={10}
								radius='xl'
								c={muted ? 'gray' : undefined}
								style={{ cursor: !muted ? 'pointer' : undefined }}
								onClick={(e) => {
									if (muted) return;
									const { x: barX, width: barWidth } =
										e.currentTarget.getBoundingClientRect();
									const posInBar = e.clientX - barX;
									const percentOfBar = clamp(posInBar / barWidth, 0, 1);
									player.send({
										type: 'setVolume',
										volume: percentOfBar >= 0.97 ? 1 : percentOfBar,
									});
								}}
							/>
						</Group>
					</Stack>
				</Group>
				<Group justify='center'>
					<ActionIcon
						size='xl'
						radius='xl'
						onClick={() => player.send({ type: 'setShuffle', shuffle: !shuffle })}
					>
						{shuffle ? <TbArrowsShuffle2 /> : <TbArrowsShuffle />}
					</ActionIcon>
					<ActionIcon
						size='xl'
						radius='xl'
						onClick={() => player.send({ type: 'seek', seconds: 0 })}
						onDoubleClick={() => player.send({ type: 'prev' })}
					>
						<TbPlayerSkipBackFilled />
					</ActionIcon>
					<ActionIcon
						size={54}
						radius='xl'
						loading={status === 'loading'}
						onClick={() => player.send({ type: 'toggle' })}
					>
						{status === 'playing' ? <TbPlayerPause size={28} /> : <TbPlayerPlay size={28} />}
					</ActionIcon>
					<ActionIcon size='xl' radius='xl' onClick={() => player.send({ type: 'next' })}>
						<TbPlayerSkipForwardFilled />
					</ActionIcon>
					<ActionIcon
						size='xl'
						radius='xl'
						onClick={() =>
							player.send({ type: 'setLoop', mode: loopMode === 'queue' ? 'song' : 'queue' })
						}
					>
						{loopMode === 'queue' ? <TbRepeat /> : <TbRepeatOnce />}
					</ActionIcon>
				</Group>
			</Stack>
		</Box>
	);
};
