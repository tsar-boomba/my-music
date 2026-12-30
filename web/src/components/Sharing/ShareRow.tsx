import { ActionIcon, Box, CopyButton, Group, Menu, Text, Tooltip } from '@mantine/core';
import { TbCheck, TbClock, TbCopy, TbDots, TbLinkOff } from 'react-icons/tb';
import type { Share } from '../../types/Share';
import { useServerOrigin } from '../../utils/serverOrigin';
import { EXPIRIES, deleteShare, expiryText, updateShare } from '../../utils/shares';
import { showError } from '../../utils/showError';
import * as classes from '../Library/Library.css';

const KINDS = { track: 'Song', album: 'Album', playlist: 'Playlist' };

/** A link, with what can be done to it */
export const ShareRow = ({ share, titled, mine }: { share: Share; titled?: boolean; mine: boolean }) => {
	const origin = useServerOrigin();
	const url = `${origin}/share/${share.token}`;
	return (
		<Group className={classes.item} wrap='nowrap' gap='xs'>
			<Box flex={1} miw={0}>
				{titled ? (
					<Text fw={600} truncate>
						{share.title}
					</Text>
				) : (
					<Text size='sm' truncate ff='monospace'>
						{url}
					</Text>
				)}
				<Text size='sm' c='dimmed' truncate>
					{[titled && KINDS[share.kind], expiryText(share), !mine && share.username].filter(Boolean).join(' · ')}
				</Text>
			</Box>
			<CopyButton value={url}>
				{({ copied, copy }) => (
					<Tooltip label={copied ? 'Copied' : 'Copy Link'}>
						<ActionIcon size='lg' onClick={copy} disabled={!origin} aria-label='Copy link'>
							{copied ? <TbCheck size={18} /> : <TbCopy size={18} />}
						</ActionIcon>
					</Tooltip>
				)}
			</CopyButton>
			<Menu position='bottom-end'>
				<Menu.Target>
					<ActionIcon size='lg' aria-label='More'>
						<TbDots size={18} />
					</ActionIcon>
				</Menu.Target>
				<Menu.Dropdown>
					{mine && (
						<>
							<Menu.Label>From now, it lasts</Menu.Label>
							{EXPIRIES.map(({ label, expiresIn }) => (
								<Menu.Item
									key={label}
									leftSection={<TbClock />}
									onClick={() => updateShare(share.token, { expiresIn }).catch(showError)}
								>
									{label}
								</Menu.Item>
							))}
							<Menu.Divider />
						</>
					)}
					<Menu.Item leftSection={<TbLinkOff />} c='red' onClick={() => deleteShare(share.token).catch(showError)}>
						Turn Off
					</Menu.Item>
				</Menu.Dropdown>
			</Menu>
		</Group>
	);
};
