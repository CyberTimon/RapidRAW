import { useSyncExternalStore } from 'react';
import { Theme } from '../types/settings';
import { resolveThemeId, systemThemeQuery } from '../utils/themes';

const subscribe = (onChange: () => void) => {
  const query = systemThemeQuery();
  query.addEventListener('change', onChange);
  return () => query.removeEventListener('change', onChange);
};

export const useResolvedTheme = (theme: string | undefined | null): Theme => {
  useSyncExternalStore(subscribe, () => systemThemeQuery().matches);
  return resolveThemeId(theme);
};
