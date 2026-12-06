// The app's first page, asking which server to open. Bundled in the app
import '@mantine/core/styles.css';
import { Button, Center, Group, MantineProvider, Stack, Text, TextInput } from '@mantine/core';
import { useEffect, useState } from 'react';
import ReactDOM from 'react-dom/client';
import { NativeTheme } from './components/NativeTheme';
import { commands } from './player/bindings';
import { theme } from './theme';

const Setup = () => {
	const [url, setUrl] = useState('');
	const [connecting, setConnecting] = useState(false);
	const [error, setError] = useState('');
	// Changing servers, it can go back to the one it has
	const [current, setCurrent] = useState<string | null>(null);
	useEffect(() => {
		commands.currentServer().then(({ server, unreachable }) => {
			setCurrent(server);
			if (server) setUrl(server);
			if (server && unreachable) setError(`Couldn't reach ${new URL(server).host}`);
		}, console.error);
	}, []);

	return (
		<Center h='100vh'>
			<Stack
				component='form'
				w={260}
				onSubmit={async (e) => {
					e.preventDefault();
					if (!url.trim()) return;
					setConnecting(true);
					setError('');
					try {
						await commands.setServer(url);
					} catch (e) {
						setError(String(e));
						setConnecting(false);
					}
				}}
			>
				<TextInput
					label='Server'
					placeholder='music.example.com'
					autoFocus
					value={url}
					onChange={(e) => setUrl(e.currentTarget.value)}
				/>
				{error && <Text c='red'>{error}</Text>}
				{current && (
					<Text size='xs' c='dimmed'>
						Songs downloaded from each server stay with it.
					</Text>
				)}
				<Group grow>
					{current && (
						<Button
							variant='light'
							color='gray'
							disabled={connecting}
							onClick={() => commands.goOnline().catch((e) => setError(String(e)))}
						>
							Cancel
						</Button>
					)}
					<Button type='submit' loading={connecting}>
						Connect
					</Button>
				</Group>
			</Stack>
		</Center>
	);
};

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
	<MantineProvider theme={theme}>
		<NativeTheme />
		<Setup />
	</MantineProvider>,
);
