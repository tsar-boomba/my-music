import { useEffect, useState } from 'react';
import { IN_APP } from '../inApp';

/** Where the server is. The app serves its pages itself, so it's the app that knows */
export const useServerOrigin = () => {
	const [origin, setOrigin] = useState(IN_APP ? '' : location.origin);
	useEffect(() => {
		if (!IN_APP) return;
		import('../player/bindings')
			.then(({ commands }) => commands.currentServer())
			.then((setup) => setup.server && setOrigin(new URL(setup.server).origin))
			.catch(() => {});
	}, []);
	return origin;
};
