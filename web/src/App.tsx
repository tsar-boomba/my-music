import '@mantine/core/styles.css';
import '@mantine/dropzone/styles.css';
import '@mantine/notifications/styles.css';
import { MantineProvider } from '@mantine/core';
import { ModalsProvider } from '@mantine/modals';
import { Notifications } from '@mantine/notifications';
import { UploadWatcher } from './components/UploadWatcher';
import { AppUpdate } from './components/AppUpdate';
import { ErrorBoundary } from './components/ErrorBoundary';
import { useIsMobile } from './components/Layout';
import { theme } from './theme';
import { Outlet, useLocation } from 'react-router';
import { Layout } from './components/Layout';
import { NativeTheme } from './components/NativeTheme';
import { useEffect } from 'react';
import { startupMark } from './utils/startup';
import { useModalSwipe } from './utils/gestures';

export default function App() {
	const location = useLocation();
	const mobile = useIsMobile();
	useModalSwipe();
	// Once it's drawn
	useEffect(() => {
		requestAnimationFrame(() => startupMark('first render'));
	}, []);

	if (location.pathname === '/login') {
		return (
			<MantineProvider theme={theme}>
				<NativeTheme />
				<ModalsProvider>
					<Outlet />
				</ModalsProvider>
			</MantineProvider>
		);
	}

	return (
		<MantineProvider theme={theme}>
			<NativeTheme />
			<ModalsProvider>
				<Notifications
					position={mobile ? 'top-center' : 'top-right'}
					style={{ marginTop: 'env(safe-area-inset-top)' }}
				/>
				<UploadWatcher />
				<AppUpdate />
				<Layout>
					{/* A new page starts over, like another album's search */}
					<ErrorBoundary key={location.pathname}>
						<Outlet />
					</ErrorBoundary>
				</Layout>
			</ModalsProvider>
		</MantineProvider>
	);
}
