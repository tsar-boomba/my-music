import { ReactNode, useMemo, useRef } from 'react';
import { DesktopLayout } from './DesktopLayout';
import { MobileLayout } from './MobileLayout';
import { useIsMobile } from './nav';
import { OfflineBanner } from './OfflineBanner';
import { PlaybackManager, PlaybackManagerProvider, PlayingManagerContext } from '../Playback/PlaybackManager';

export const Layout = ({ children }: { children?: ReactNode }) => {
	const mobile = useIsMobile();
	const playbackRef = useRef<PlayingManagerContext>({
		playing: null,
		startSession: () => console.log('default setplaying unreachable'),
		addToQueue: () => console.log('default addToQueue unreachable'),
		prepare: () => {},
	});
	const playbackManager = useMemo(() => <PlaybackManager ref={playbackRef} />, []);
	const Shell = mobile ? MobileLayout : DesktopLayout;

	return (
		<PlaybackManagerProvider ref={playbackRef}>
			<Shell playbackManager={playbackManager}>
				<OfflineBanner />
				{children}
			</Shell>
		</PlaybackManagerProvider>
	);
};
