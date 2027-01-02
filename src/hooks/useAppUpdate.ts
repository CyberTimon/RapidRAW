import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-shell';
import { Invokes } from '../types/invokes';

const DOWNLOAD_PAGE = 'https://www.getrapidraw.com/download';
const LATEST_RELEASE_API = 'https://api.github.com/repos/CyberTimon/RapidRAW/releases/latest';

interface UpdateProgress {
  downloaded: number;
  total: number | null;
}

export type UpdatePhase = 'idle' | 'installing' | 'failed';

const compareVersions = (v1: string, v2: string) => {
  const parts1 = v1.split('.').map(Number);
  const parts2 = v2.split('.').map(Number);
  const len = Math.max(parts1.length, parts2.length);
  for (let i = 0; i < len; i++) {
    const p1 = parts1[i] || 0;
    const p2 = parts2[i] || 0;
    if (p1 < p2) return -1;
    if (p1 > p2) return 1;
  }
  return 0;
};

async function latestFromGitHub(appVersion: string): Promise<string | null> {
  const response = await fetch(LATEST_RELEASE_API);
  if (!response.ok) throw new Error('Failed to fetch latest release info from GitHub.');
  const data = await response.json();
  const tag: string | undefined = data.tag_name;
  if (!tag) return null;
  const latest = tag.startsWith('v') ? tag.substring(1) : tag;
  return compareVersions(appVersion, latest) < 0 ? latest : null;
}

export function useAppUpdate(appVersion: string, enabled: boolean) {
  const [inApp, setInApp] = useState(false);
  const [latestVersion, setLatestVersion] = useState('');
  const [isUpdateAvailable, setIsUpdateAvailable] = useState(false);
  const [phase, setPhase] = useState<UpdatePhase>('idle');
  const [progress, setProgress] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!appVersion || !enabled) return;
    let cancelled = false;

    const checkVersion = async () => {
      try {
        const supported = await invoke<boolean>(Invokes.AppUpdateSupported).catch(() => false);
        if (cancelled) return;
        setInApp(supported);
        if (supported) {
          const version = await invoke<string | null>(Invokes.CheckAppUpdate);
          if (cancelled) return;
          setLatestVersion(version ?? appVersion);
          setIsUpdateAvailable(!!version);
        } else {
          const newer = await latestFromGitHub(appVersion);
          if (cancelled) return;
          setLatestVersion(newer ?? appVersion);
          setIsUpdateAvailable(!!newer);
        }
      } catch (e) {
        console.error('Error checking for updates:', e);
      }
    };

    checkVersion();
    return () => {
      cancelled = true;
      setLatestVersion('');
      setIsUpdateAvailable(false);
    };
  }, [appVersion, enabled]);

  const startUpdate = useCallback(async () => {
    if (!isUpdateAvailable || phase === 'installing') return;
    if (!inApp) {
      open(DOWNLOAD_PAGE);
      return;
    }
    setPhase('installing');
    setError(null);
    setProgress(null);
    const unlisten = await listen<UpdateProgress>('app-update-progress', ({ payload }) => {
      setProgress(payload.total ? Math.min(1, payload.downloaded / payload.total) : null);
    });
    try {
      await invoke(Invokes.InstallAppUpdate);
    } catch (e) {
      console.error('Update failed:', e);
      setError(String(e));
      setPhase('failed');
    } finally {
      unlisten();
    }
  }, [inApp, isUpdateAvailable, phase]);

  return { latestVersion, isUpdateAvailable, inApp, phase, progress, error, startUpdate };
}
