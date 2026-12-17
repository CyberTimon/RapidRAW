import { useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../types/invokes';

const INTERVAL_MS = 1000;
const EVENTS = ['pointerdown', 'pointermove', 'wheel', 'keydown'] as const;

export function useUserActivity() {
  useEffect(() => {
    let last = 0;
    const note = (event: Event) => {
      if (event instanceof PointerEvent && event.type === 'pointermove' && event.buttons === 0) return;
      const now = Date.now();
      if (now - last < INTERVAL_MS) return;
      last = now;
      invoke(Invokes.NoteUserActivity).catch(() => undefined);
    };
    EVENTS.forEach((event) => window.addEventListener(event, note, { capture: true, passive: true }));
    return () => EVENTS.forEach((event) => window.removeEventListener(event, note, { capture: true }));
  }, []);
}
