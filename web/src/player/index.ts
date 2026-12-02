import { useSyncExternalStore } from 'react';
import { PlayerBackend } from './backend';
import { IN_APP } from '../inApp';
import { TauriBackend } from './tauri';
import { WebBackend } from './web';

export type { PlayerBackend } from './backend';

/** The one player for the page, native in the app so it plays in the background */
export const player: PlayerBackend = IN_APP ? new TauriBackend() : new WebBackend();

export const usePlayerSnapshot = () => useSyncExternalStore(player.subscribe, player.getSnapshot);
