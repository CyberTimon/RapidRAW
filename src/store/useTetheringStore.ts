import { create } from 'zustand';
import type { Preset } from '../types/editor';

export interface CameraSetting {
  name: string;
  current_value: string;
  choices: string[];
}

interface TetheringState {
  cameras: string[];
  isConnected: boolean;
  isDetecting: boolean;
  isCapturing: boolean;
  autoApplyPreset: Preset | null;
  autoOpenCaptured: boolean;
  selfTimer: number;
  settings: Record<string, CameraSetting>;
  lastCapturedPath: string | null;
  showGhostImage: boolean;
  liveViewRotation: number;
  liveViewFlipped: boolean;

  setTethering: (updater: Partial<TetheringState> | ((state: TetheringState) => Partial<TetheringState>)) => void;
}

export const useTetheringStore = create<TetheringState>((set) => ({
  cameras: [],
  isConnected: false,
  isDetecting: false,
  isCapturing: false,
  autoApplyPreset: null,
  autoOpenCaptured: true,
  selfTimer: 0,
  settings: {},
  lastCapturedPath: null,
  showGhostImage: false,
  liveViewRotation: 0,
  liveViewFlipped: false,

  setTethering: (updater) => set((state) => (typeof updater === 'function' ? updater(state) : updater)),
}));
