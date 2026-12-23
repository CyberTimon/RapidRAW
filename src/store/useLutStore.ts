import { invoke } from '@tauri-apps/api/core';
import { create } from 'zustand';

export interface LutEntry {
  name: string;
  path: string;
  isBuiltIn: boolean;
}

const CAMERA_LOG_NAME =
  /(?<![a-z])(?:[cdfilnsvz]|apple|canon|gopro|gp|kine|om|samsung)[-_ ]?log|(?<![a-z])(?:log(?:c|[-_ ]c(?![a-z])|3g10)|redlog|cineon|bmd[-_ ]?film)|film[-_ ]to[-_ ](?:extended[-_ ])?video/i;

export const isCameraLut = (entry: LutEntry) => !entry.isBuiltIn && CAMERA_LOG_NAME.test(entry.name);

interface LutState {
  entries: Array<LutEntry>;
  browsing: boolean;
  setEntries(entries: Array<LutEntry>): void;
  refresh(): Promise<void>;
}

const sameEntries = (a: Array<LutEntry>, b: Array<LutEntry>) =>
  a.length === b.length &&
  a.every((entry, i) => entry.path === b[i].path && entry.name === b[i].name && entry.isBuiltIn === b[i].isBuiltIn);

export const useLutStore = create<LutState>((set, get) => ({
  entries: [],
  browsing: false,
  setEntries: (entries) => set({ entries }),
  refresh: async () => {
    try {
      const entries = await invoke<Array<LutEntry>>('list_luts');
      if (!sameEntries(entries, get().entries)) set({ entries });
    } catch (err) {
      console.error('Failed to list LUTs:', err);
    }
  },
}));
