import { ActionIcon, Badge, Box, Button, Center, Group, Loader, Menu, PasswordInput, Stack, Switch, Text, TextInput } from '@mantine/core';
import { modals } from '@mantine/modals';
import { notifications } from '@mantine/notifications';
import { useState } from 'react';
import { TbChartBar, TbDots, TbKey, TbLogout, TbPlus, TbShield, TbShieldOff, TbTrash } from 'react-icons/tb';
import { useNavigate } from 'react-router';
import useSWR from 'swr';
import { apiFetcher, apiSend } from '../../api';
import { UserSummary } from '../../types/UserSummary';
import { useAuth } from '../../utils/useAuth';
import * as classes from '../Library/Library.css';
import { LoadError } from '../LoadError';

const failed = (e: unknown) => notifications.show({ color: 'red', message: e instanceof Error ? e.message : String(e) });

/** "just now", "5 min ago", "3 days ago", else the date */
const ago = (seconds: number) => {
	const minutes = Math.floor((Date.now() / 1000 - seconds) / 60);
	if (minutes < 5) return 'just now';
	if (minutes < 60) return `${minutes} min ago`;
	const hours = Math.floor(minutes / 60);
	if (hours < 24) return `${hours} h ago`;
	const days = Math.floor(hours / 24);
	if (days < 30) return `${days} ${days === 1 ? 'day' : 'days'} ago`;
	return new Date(seconds * 1000).toLocaleDateString([], { month: 'short', day: 'numeric', year: 'numeric' });
};

/** When they last used the app, or signed in, or never */
const lastSeen = (user: UserSummary) => {
	const seen = Math.max(user.lastSeenAt ?? 0, user.lastListenAt ?? 0, user.lastLoginAt ?? 0);
	return seen ? `Seen ${ago(seen)}` : 'Never signed in';
};

const NewUserForm = ({ done }: { done: () => void }) => {
	const [username, setUsername] = useState('');
	const [password, setPassword] = useState('');
	const [admin, setAdmin] = useState(false);
	const [saving, setSaving] = useState(false);
	return (
		<Stack
			component='form'
			onSubmit={async (e) => {
				e.preventDefault();
				setSaving(true);
				try {
					await apiSend('/users', 'POST', { username, password, admin });
					done();
				} catch (e) {
					failed(e);
				} finally {
					setSaving(false);
				}
			}}
		>
			<TextInput label='Username' value={username} onChange={(e) => setUsername(e.currentTarget.value)} data-autofocus />
			<PasswordInput label='Password' value={password} onChange={(e) => setPassword(e.currentTarget.value)} />
			<Switch label='Admin' checked={admin} onChange={(e) => setAdmin(e.currentTarget.checked)} />
			<Button type='submit' loading={saving} disabled={!username.trim() || !password}>
				Add
			</Button>
		</Stack>
	);
};

const PasswordForm = ({ username, done }: { username: string; done: () => void }) => {
	const [password, setPassword] = useState('');
	const [saving, setSaving] = useState(false);
	return (
		<Stack
			component='form'
			onSubmit={async (e) => {
				e.preventDefault();
				setSaving(true);
				try {
					await apiSend(`/users/${encodeURIComponent(username)}`, 'PATCH', { password });
					done();
				} catch (e) {
					failed(e);
				} finally {
					setSaving(false);
				}
			}}
		>
			<Text size='sm'>Every other device signed in as {username} needs the new password.</Text>
			<PasswordInput label='New password' value={password} onChange={(e) => setPassword(e.currentTarget.value)} data-autofocus />
			<Button type='submit' loading={saving} disabled={!password}>
				Save
			</Button>
		</Stack>
	);
};

export const Users = () => {
	const { user: me } = useAuth({ admin: true });
	const navigate = useNavigate();
	const { data: users, error, mutate } = useSWR<UserSummary[]>('/users', apiFetcher);

	if (error && !users) {
		return <LoadError error={error} />;
	}

	if (!users) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	const send = (path: string, method: string, body?: unknown) =>
		apiSend(path, method, body)
			.then(() => mutate())
			.catch(failed);

	const addUser = () => {
		const id = modals.open({
			title: 'Add User',
			centered: true,
			children: (
				<NewUserForm
					done={() => {
						modals.close(id);
						mutate();
					}}
				/>
			),
		});
	};

	const resetPassword = (username: string) => {
		const id = modals.open({
			title: `Reset ${username}'s password`,
			centered: true,
			children: <PasswordForm username={username} done={() => modals.close(id)} />,
		});
	};

	const signOut = (username: string, mine: boolean) =>
		modals.openConfirmModal({
			title: `Sign ${mine ? 'yourself' : username} out everywhere?`,
			centered: true,
			children: (
				<Text size='sm'>
					{mine
						? 'Every other device you use needs your password again. This one stays signed in.'
						: 'Every device they use needs their password again.'}
				</Text>
			),
			labels: { confirm: 'Sign Out', cancel: 'Cancel' },
			onConfirm: () => send(`/users/${encodeURIComponent(username)}/sign-out`, 'POST'),
		});

	const remove = (user: UserSummary) =>
		modals.openConfirmModal({
			title: `Delete ${user.username}?`,
			centered: true,
			children: (
				<Text size='sm'>
					Their playlists and listening history are deleted too. This can't be undone.
				</Text>
			),
			labels: { confirm: 'Delete', cancel: 'Cancel' },
			confirmProps: { color: 'red' },
			onConfirm: () => send(`/users/${encodeURIComponent(user.username)}`, 'DELETE'),
		});

	return (
		<Stack align='center' p='md'>
			<Button leftSection={<TbPlus />} onClick={addUser}>
				Add User
			</Button>
			<Stack gap={0} w='100%' maw={560}>
				{users.map((user) => {
					const mine = user.username === me?.username;
					const path = `/users/${encodeURIComponent(user.username)}`;
					return (
						<Group key={user.username} className={classes.item} wrap='nowrap' gap='sm'>
							<Box flex={1} miw={0}>
								<Group gap='xs' wrap='nowrap'>
									<Text fw={600} truncate>
										{user.username}
									</Text>
									{user.admin && (
										<Badge size='sm' variant='light'>
											Admin
										</Badge>
									)}
									{mine && (
										<Badge size='sm' variant='light' color='gray'>
											You
										</Badge>
									)}
								</Group>
								<Text size='sm' c='dimmed'>
									{lastSeen(user)} · {Math.round(user.listenedSeconds / 60).toLocaleString()} min ·{' '}
									{user.songs.toLocaleString()} songs · {user.playlists}{' '}
									{user.playlists === 1 ? 'playlist' : 'playlists'}
								</Text>
							</Box>
							<Menu position='bottom-end'>
								<Menu.Target>
									<ActionIcon size='lg' variant='subtle' color='gray' aria-label='More'>
										<TbDots size={18} />
									</ActionIcon>
								</Menu.Target>
								<Menu.Dropdown>
									<Menu.Item
										leftSection={<TbChartBar />}
										onClick={() => navigate(mine ? '/stats' : `/stats?user=${encodeURIComponent(user.username)}`)}
									>
										Stats
									</Menu.Item>
									{!mine &&
										(user.admin ? (
											<Menu.Item leftSection={<TbShieldOff />} onClick={() => send(path, 'PATCH', { admin: false })}>
												Remove Admin
											</Menu.Item>
										) : (
											<Menu.Item leftSection={<TbShield />} onClick={() => send(path, 'PATCH', { admin: true })}>
												Make Admin
											</Menu.Item>
										))}
									<Menu.Item leftSection={<TbKey />} onClick={() => resetPassword(user.username)}>
										Reset Password
									</Menu.Item>
									<Menu.Item leftSection={<TbLogout />} onClick={() => signOut(user.username, mine)}>
										Sign Out Everywhere
									</Menu.Item>
									{/* The config's user would come back on restart */}
									{!mine && !user.config && (
										<Menu.Item leftSection={<TbTrash />} c='red' onClick={() => remove(user)}>
											Delete
										</Menu.Item>
									)}
								</Menu.Dropdown>
							</Menu>
						</Group>
					);
				})}
			</Stack>
		</Stack>
	);
};
