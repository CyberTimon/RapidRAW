import { debouncedSave, debouncedSetHistory } from '../hooks/useEditorActions';
import { useUIStore } from '../store/useUIStore';

export type InterfaceScope = 'app' | 'editor' | 'library' | 'timeline';

export function restoreInterface(scope: InterfaceScope): void {
  try {
    debouncedSave.flush();
    debouncedSetHistory.flush();
  } catch (err) {
    console.error('Failed to flush pending edits while restoring the interface:', err);
  }
  if (scope === 'app' || scope === 'editor') {
    useUIStore.getState().setUI({ activeView: 'library' });
  }
}
