/** Running in the native app, where the page can reach native code */
export const IN_APP = '__TAURI_INTERNALS__' in window;
