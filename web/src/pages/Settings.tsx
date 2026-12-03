import { Tabs } from '@mantine/core';
import { useLocalStorage } from '@mantine/hooks';
import { Sources } from '../components/Settings/Sources';
import { Tags } from '../components/Settings/Tags';
import { useAuth } from '../utils/useAuth';
import { Users } from '../components/Settings/Users';
import { Jobs } from '../components/Settings/Jobs';
import { Playback } from '../components/Settings/Playback';
import { Server } from '../components/Settings/Server';
import * as classes from '../components/Library/Library.css';

export const Settings = () => {
	const {} = useAuth({ admin: true });
	const [tab, setTab] = useLocalStorage({
		key: 'settingsTab',
		defaultValue: 'sources'
	})

	return <Tabs value={tab} p='md'>
		<Tabs.List className={classes.tabs}>
			<Tabs.Tab value='users' onClick={() => setTab('users')}>Users</Tabs.Tab>
			<Tabs.Tab value='sources' onClick={() => setTab('sources')}>Sources</Tabs.Tab>
			<Tabs.Tab value='tags' onClick={() => setTab('tags')}>Tags</Tabs.Tab>
			<Tabs.Tab value='jobs' onClick={() => setTab('jobs')}>Jobs</Tabs.Tab>
			<Tabs.Tab value='playback' onClick={() => setTab('playback')}>Playback</Tabs.Tab>
			<Tabs.Tab value='server' onClick={() => setTab('server')}>Server</Tabs.Tab>
		</Tabs.List>

		<Tabs.Panel value='users'>
			<Users />
		</Tabs.Panel>

		<Tabs.Panel value='sources'>
			<Sources />
		</Tabs.Panel>

		<Tabs.Panel value='tags'>
			<Tags />
		</Tabs.Panel>

		<Tabs.Panel value='jobs'>
			{tab === 'jobs' && <Jobs />}
		</Tabs.Panel>

		<Tabs.Panel value='playback'>
			<Playback />
		</Tabs.Panel>

		<Tabs.Panel value='server'>
			{tab === 'server' && <Server />}
		</Tabs.Panel>
	</Tabs>;
};
