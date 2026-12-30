import useSWR, { mutate } from 'swr';
import { apiFetcher, apiSend } from '../api';
import type { NewShare } from '../types/NewShare';
import type { Share } from '../types/Share';
import type { SharePatch } from '../types/SharePatch';

/** The user's links that still open, newest first. Everyone's for admins with `all` */
export const useShares = (all = false) => useSWR<Share[]>(all ? '/shares?all=true' : '/shares', apiFetcher);

const refresh = () => mutate((key) => typeof key === 'string' && key.startsWith('/shares'));

export const createShare = async (share: NewShare) => {
	const made = await apiSend<Share>('/shares', 'POST', share);
	await refresh();
	return made;
};

export const updateShare = async (token: string, patch: SharePatch) => {
	await apiSend(`/shares/${token}`, 'PATCH', patch);
	await refresh();
};

export const deleteShare = async (token: string) => {
	await apiSend(`/shares/${token}`, 'DELETE');
	await refresh();
};

const DAY = 24 * 60 * 60;

/** How long links can last, in seconds. Null is permanent */
export const EXPIRIES: { label: string; expiresIn: number | null }[] = [
	{ label: '1 day', expiresIn: DAY },
	{ label: '7 days', expiresIn: 7 * DAY },
	{ label: '30 days', expiresIn: 30 * DAY },
	{ label: 'Permanent', expiresIn: null },
];

export const expiryText = ({ expiresAt }: Share) => {
	if (expiresAt == null) return 'Permanent';
	const hours = (expiresAt - Date.now() / 1000) / 3600;
	if (hours < 1) return 'Ends within an hour';
	if (hours < 48) return `Ends in ${Math.round(hours)} hours`;
	return `Ends in ${Math.round(hours / 24)} days`;
};
