import { ReactNode, useMemo, useRef } from 'react';
import { DesktopLayout } from './DesktopLayout';
import { MobileLayout } from './MobileLayout';
import { useIsMobile } from './nav';
import { PlaybackManager, PlaybackManagerProvider, PlayingManagerContext } from '../Playback/PlaybackManager';

export const Layout = ({ children }: { children?: ReactNode }) => {
	const mobile = useIsMobile();
	const playbackRef = useRef<PlayingManagerContext>({
		playing: null,
		startSession: () => console.log('default setplaying unreachable'),
	});
	const playbackManager = useMemo(() => <PlaybackManager ref={playbackRef} />, []);
	const Shell = mobile ? MobileLayout : DesktopLayout;

	return (
		<PlaybackManagerProvider ref={playbackRef}>
			<Shell playbackManager={playbackManager}>{children}</Shell>
		</PlaybackManagerProvider>
	);
};
