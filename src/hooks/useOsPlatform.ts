import { useMemo } from 'react';
import { arch, platform } from '@tauri-apps/plugin-os';

export const supportsObjectRemoval = (osPlatform: string) =>
  ['windows', 'linux'].includes(osPlatform) || (osPlatform === 'macos' && arch() === 'aarch64');

export function useOsPlatform() {
  return useMemo(() => {
    try {
      return platform();
    } catch (_error) {
      return '';
    }
  }, []);
}
