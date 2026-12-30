import { Indicator, Tabs } from '@mantine/core';
import { useLocalStorage } from '@mantine/hooks';
import { Sources } from '../components/Settings/Sources';
import { Tags } from '../components/Settings/Tags';
import { useAuth } from '../utils/useAuth';
import { Users } from '../components/Settings/Users';
import { Jobs } from '../components/Settings/Jobs';
import { Playback } from '../components/Settings/Playback';
import { Server } from '../components/Settings/Server';
import { Downloads } from '../components/Settings/Downloads';
import { AllSharedLinks } from '../components/Sharing/SharedLinks';
import { StorageReads } from '../components/Settings/StorageReads';
import { useDownloads } from '../utils/downloads';
import * as classes from '../components/Library/Library.css';
import { useJobProblems } from '../components/Layout/nav';

export const Settings = () => {
	const { user } = useAuth({ admin: true });
	const { data: jobs } = useJobProblems(!!user?.admin);
	const failed = jobs?.problems.some((p) => p.status === 'failed');
	const { status: downloads } = useDownloads();
	const [tab, setTab] = useLocalStorage({
		key: 'settingsTab',
		defaultValue: 'sources'
	})

	return <Tabs value={tab} p='md'>
		<Tabs.List className={classes.tabs}>
			<Tabs.Tab value='users' onClick={() => setTab('users')}>Users</Tabs.Tab>
			<Tabs.Tab value='links' onClick={() => setTab('links')}>Shared Links</Tabs.Tab>
			<Tabs.Tab value='sources' onClick={() => setTab('sources')}>Sources</Tabs.Tab>
			<Tabs.Tab value='tags' onClick={() => setTab('tags')}>Tags</Tabs.Tab>
			<Tabs.Tab value='jobs' onClick={() => setTab('jobs')}>
				<Indicator size={6} offset={-4} color='red' disabled={!failed}>
					Jobs
				</Indicator>
			</Tabs.Tab>
			<Tabs.Tab value='storage' onClick={() => setTab('storage')}>Storage</Tabs.Tab>
			<Tabs.Tab value='playback' onClick={() => setTab('playback')}>Playback</Tabs.Tab>
			{downloads && <Tabs.Tab value='downloads' onClick={() => setTab('downloads')}>Downloads</Tabs.Tab>}
			<Tabs.Tab value='server' onClick={() => setTab('server')}>Server</Tabs.Tab>
		</Tabs.List>

		<Tabs.Panel value='users'>
			<Users />
		</Tabs.Panel>

		<Tabs.Panel value='links'>
			{tab === 'links' && <AllSharedLinks />}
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

		<Tabs.Panel value='storage'>
			{tab === 'storage' && <StorageReads />}
		</Tabs.Panel>

		<Tabs.Panel value='playback'>
			<Playback />
		</Tabs.Panel>

		<Tabs.Panel value='downloads'>
			<Downloads />
		</Tabs.Panel>

		<Tabs.Panel value='server'>
			{tab === 'server' && <Server />}
		</Tabs.Panel>
	</Tabs>;
};
