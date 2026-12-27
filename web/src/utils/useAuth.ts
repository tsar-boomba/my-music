import { User } from '../types/User';
import { apiUrl } from '../api';
import { useEffect } from 'react';
import useSWR from 'swr';
import { useNavigate } from 'react-router';
import { IN_APP, NATIVE_API } from '../inApp';
import { clearSaved } from './saved';

// Last signed in user, so pages don't wait on the check to show
const USER_KEY = 'auth-user';
const savedUser = (): User | undefined => {
	try {
		return JSON.parse(localStorage.getItem(USER_KEY) ?? 'null') ?? undefined;
	} catch {
		return undefined;
	}
};
const cachedUser = savedUser();

// The app serves the page itself, so the first check is the first time the
// server's asked. Builds before it could stay without the server go to their
// offline page or back to setup
let checked = false;
const firstCheck = () => {
	if (checked) return;
	checked = true;
	NATIVE_API.then(async (api) => {
		if (api >= 2) return;
		const { commands } = await import('../player/bindings');
		await commands.serverUnreachable();
	}).catch(console.error);
};

export const authFetcher = (url: string): Promise<User | undefined> =>
	fetch(url, { credentials: 'include' }).then(
		(res) => {
			// Can't reach the server, still whoever was signed in
			if (IN_APP && res.headers.get('x-my-music-offline')) {
				firstCheck();
				return savedUser();
			}
			checked = true;
			if (res.status === 401) {
				localStorage.removeItem(USER_KEY);
				clearSaved();
				throw new Error('unauthorized');
			} else if (res.ok) {
				return res.json().then((user: User) => {
					localStorage.setItem(USER_KEY, JSON.stringify(user));
					return user;
				});
			} else return savedUser();
		},
		(e) => {
			console.error(e);
			return savedUser();
		},
	);

export const useAuth = ({ admin, allowAnon }: { admin?: boolean; allowAnon?: boolean } = {}): {
	user?: User;
} => {
	const navigate = useNavigate();
	const { data: user, error } = useSWR(apiUrl('/check-auth'), authFetcher, {
		fallbackData: cachedUser,
	});

	useEffect(() => {
		if (error && !allowAnon) navigate('/login');
		else if (admin && user && !user.admin) navigate('/');
	}, [error, user]);

	// The saved user is stale once the server says no
	return { user: error ? undefined : user };
};
