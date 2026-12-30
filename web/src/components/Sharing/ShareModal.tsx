import { Button, SegmentedControl, Stack, Text } from '@mantine/core';
import { openModal } from '@mantine/modals';
import { useState } from 'react';
import { TbLink } from 'react-icons/tb';
import type { ShareKind } from '../../types/ShareKind';
import { EXPIRIES, createShare, useShares } from '../../utils/shares';
import { showError } from '../../utils/showError';
import { ShareRow } from './ShareRow';

type Props = { kind: ShareKind; id: number };

const FOLLOWS = {
	track: '',
	album: ' Songs added to it later are included.',
	playlist: ' Changes you make to it show up there.',
};

const ShareModal = ({ kind, id }: Props) => {
	const { data: shares } = useShares();
	const [lasts, setLasts] = useState('7 days');
	const [creating, setCreating] = useState(false);
	const links = shares?.filter((s) => s.kind === kind && s.itemId === id) ?? [];

	const create = async () => {
		setCreating(true);
		const { expiresIn } = EXPIRIES.find((e) => e.label === lasts)!;
		await createShare({ kind, itemId: id, expiresIn }).catch(showError);
		setCreating(false);
	};

	return (
		<Stack>
			<Text size='sm' c='dimmed'>
				Anyone with the link can play it, without an account.{FOLLOWS[kind]}
			</Text>
			<SegmentedControl
				fullWidth
				aria-label='How long it lasts'
				data={EXPIRIES.map((e) => e.label)}
				value={lasts}
				onChange={setLasts}
			/>
			<Button leftSection={<TbLink />} loading={creating} onClick={create}>
				Create Link
			</Button>
			{!!links.length && (
				<div>
					{links.map((share) => (
						<ShareRow key={share.token} share={share} mine />
					))}
				</div>
			)}
		</Stack>
	);
};

export const openShare = ({ title, ...props }: Props & { title: string }) =>
	openModal({ title: `Share ${title}`, children: <ShareModal {...props} /> });
