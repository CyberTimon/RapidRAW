import { useEffect } from 'react';
import { closeTopModal } from '../store/useUIStore';
import { useSettingsStore } from '../store/useSettingsStore';

export function useAndroidBackHandler() {
  useEffect(() => {
    const osPlatform = useSettingsStore.getState().osPlatform;
    if (osPlatform !== 'android') return;

    (window as any).__handleAndroidBack = () => {
      if (closeTopModal()) return;

      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true, cancelable: true }),
      );
    };

    return () => {
      delete (window as any).__handleAndroidBack;
    };
  }, []);
}
