import { useEffect, useMemo } from 'react';
import { create } from 'zustand';
import { useShallow } from 'zustand/react/shallow';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { Invokes } from '../types/invokes';
import { KeywordSuggestion } from '../types/organize';
import { KeywordPath, keywordKey } from '../utils/keywords';
import { useSettingsStore } from './useSettingsStore';
import { isProjectPath } from './videoIntegration';

const AUTO_SUGGEST_LIMIT = 48;
const AUTO_SUGGEST_DELAY_MS = 250;
const MAX_ENTRIES = 8;

export type SuggestionChannel = 'panel' | 'menu' | 'culling';

interface SuggestionEntry {
  suggestions: Array<KeywordSuggestion> | null;
  isLoading: boolean;
  isRequested: boolean;
  isEmpty: boolean;
  run: number;
}

const IDLE: SuggestionEntry = { suggestions: null, isLoading: false, isRequested: false, isEmpty: false, run: 0 };

const useSuggestionsStore = create<{ entries: Record<string, SuggestionEntry> }>(() => ({ entries: {} }));

const suggestionKey = (paths: Array<string>) => [...paths].sort().join('\n');

export const useKeywordSuggestions = (paths: Array<string>) => {
  const key = useMemo(() => suggestionKey(paths), [paths]);
  return useSuggestionsStore(
    useShallow((state) => {
      const { suggestions, isLoading, isRequested, isEmpty } = state.entries[key] ?? IDLE;
      return { suggestions, isLoading, isRequested, isEmpty };
    }),
  );
};

const hasSuggestionsFor = (paths: Array<string>) => suggestionKey(paths) in useSuggestionsStore.getState().entries;

const setEntry = (key: string, update: (entry: SuggestionEntry | undefined) => SuggestionEntry | null) =>
  useSuggestionsStore.setState(({ entries }) => {
    const { [key]: current, ...rest } = entries;
    const next = update(current);
    if (!next) return { entries: rest };
    const kept = Object.entries(rest).slice(-(MAX_ENTRIES - 1));
    return { entries: { ...Object.fromEntries(kept), [key]: next } };
  });

const pending: Record<SuggestionChannel, string | null> = { panel: null, menu: null, culling: null };
let run = 0;

export const suggestKeywords = async (paths: Array<string>, channel: SuggestionChannel, isRequested = true) => {
  const key = suggestionKey(paths);
  const id = ++run;
  const isCurrent = () => useSuggestionsStore.getState().entries[key]?.run === id;
  pending[channel] = key;
  setEntry(key, () => ({ ...IDLE, isLoading: true, isRequested, run: id }));
  try {
    const suggestions = await invoke<Array<KeywordSuggestion> | null>(Invokes.KeywordSuggestions, {
      paths: paths.filter((path) => !isProjectPath(path)),
      channel,
    });
    if (!isCurrent()) return;
    setEntry(key, (entry) =>
      suggestions && entry ? { ...entry, suggestions, isLoading: false, isEmpty: suggestions.length === 0 } : null,
    );
  } catch (err) {
    console.error('Failed to suggest keywords:', err);
    if (!isCurrent()) return;
    setEntry(key, () => null);
    if (isRequested) toast.error(i18n.t('library.keywording.suggestFailed', { error: String(err) }));
  } finally {
    if (pending[channel] === key) pending[channel] = null;
  }
};

export const useAutoSuggestions = (paths: Array<string>, channel: SuggestionChannel) => {
  const isEnabled = useSettingsStore((state) => state.appSettings?.enableAiTagging ?? false);
  const key = suggestionKey(paths);

  useEffect(() => {
    if (!isEnabled || paths.length === 0 || paths.length > AUTO_SUGGEST_LIMIT) return;
    const timer = setTimeout(() => {
      if (!hasSuggestionsFor(paths)) void suggestKeywords(paths, channel, false);
    }, AUTO_SUGGEST_DELAY_MS);
    return () => clearTimeout(timer);
  }, [isEnabled, key, channel]);
};

export const cancelSuggestions = (channel: SuggestionChannel) => {
  if (!pending[channel]) return;
  pending[channel] = null;
  void invoke(Invokes.KeywordSuggestions, { paths: [], channel }).catch(() => {});
};

export const dropSuggestion = (paths: Array<string>, keyword: KeywordPath) =>
  setEntry(suggestionKey(paths), (entry) =>
    entry
      ? {
          ...entry,
          suggestions:
            entry.suggestions?.filter((suggestion) => keywordKey(suggestion.path) !== keywordKey(keyword)) ?? null,
        }
      : null,
  );

export const dismissSuggestion = (paths: Array<string>, keyword: KeywordPath) => {
  dropSuggestion(paths, keyword);
  invoke(Invokes.KeywordDismissSuggestion, { paths, keyword }).catch((err) =>
    console.error('Failed to dismiss keyword suggestion:', err),
  );
};
