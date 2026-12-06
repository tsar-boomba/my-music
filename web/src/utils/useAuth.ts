import { User } from '../types/User';
import { apiUrl } from '../api';
import useSWR from 'swr';
import { useNavigate } from 'react-router';
import { IN_APP, OFFLINE } from '../inApp';
import { offlineFetch } from '../api/offline';
import { clearSaved } from './saved';

// Last signed in user, so pages don't wait on the check to show
const USER_KEY = 'auth-user';
const savedUser = (): User | undefined => {
	if (OFFLINE) return undefined;
	try {
		return JSON.parse(localStorage.getItem(USER_KEY) ?? 'null') ?? undefined;
	} catch {
		return undefined;
	}
};
const cachedUser = savedUser();

// The app serves the page itself, so the first check is the first time the
// server's asked. Not there, the app goes offline or back to setup
let checked = false;
const firstCheck = (res: Response) => {
	if (checked) return false;
	checked = true;
	if (!IN_APP || !res.headers.get('x-my-music-offline')) return false;
	import('../player/bindings')
		.then(({ commands }) => commands.serverUnreachable())
		.catch(console.error);
	return true;
};

export const authFetcher = (url: string): Promise<User | undefined> =>
	OFFLINE ? offlineFetch<User>('/check-auth') : fetch(url, { credentials: 'include' }).then(
		(res) => {
			if (firstCheck(res)) return undefined;
			if (res.status === 401) {
				localStorage.removeItem(USER_KEY);
				clearSaved();
				throw new Error('unauthorized');
			} else if (res.ok) {
				return res.json().then((user: User) => {
					localStorage.setItem(USER_KEY, JSON.stringify(user));
					return user;
				});
			} else return Promise.resolve(undefined);
		},
		(e) => {
			console.error(e);
			return undefined;
		},
	);

export const useAuth = ({ admin, allowAnon }: { admin?: boolean; allowAnon?: boolean } = {}): {
	user?: User;
} => {
	const navigate = useNavigate();
	const { data: user, error } = useSWR(apiUrl('/check-auth'), authFetcher, {
		fallbackData: cachedUser,
	});

	if (error && !allowAnon) {
		navigate('/login');
	}

	if (user && admin) {
		if (!user.admin) navigate('/');
	}

	// The saved user is stale once the server says no
	return { user: error ? undefined : user };
};
