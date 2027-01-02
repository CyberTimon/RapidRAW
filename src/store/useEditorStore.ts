import { RefObject } from 'react';
import { create } from 'zustand';
import debounce from 'lodash.debounce';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { Invokes } from '../types/invokes';
import { Adjustments, INITIAL_ADJUSTMENTS, MaskContainer, CropGeometry, pickCropGeometry } from '../utils/adjustments';
import {
  SelectedImage,
  WaveformData,
  BrushSettings,
  ChannelConfig,
  OverlayMode,
  type HistoryRecord,
  type HistoryStep,
  type PersistedHistoryStep,
  type SpeedEditTarget,
  type ImageDefaults,
} from '../types/editor';
import { CompareView } from '../types/settings';
import { ImageDimensions } from '../hooks/useImageRenderSize';
import { ToolType } from '../types/masks';
import { describeHistoryChange, describeHistoryKeys, isSameValue } from '../utils/editHistory';
import { adjustmentsFromMetadata } from '../utils/developDefaults';
import { HslMixerProperty } from '../utils/hslMixer';
import { getCroppedDimensions } from '../utils/cropUtils';
import { getDevicePixelRatio } from '../utils/displayScale';
import type { SubjectBox } from '../utils/maskUtils';

export type CenterMarker = 'vignette' | 'centre';

interface InteractivePatch {
  url: string;
  normX: number;
  normY: number;
  normW: number;
  normH: number;
}

interface BaseRenderSize extends ImageDimensions {
  containerHeight: number;
  containerWidth: number;
  offsetX: number;
  offsetY: number;
}

export type WgpuPhase = 'hidden' | 'arming' | 'live';

interface EditorState {
  // Core Image & Adjustments
  selectedImage: SelectedImage | null;
  adjustments: Adjustments;
  previewOverride: Adjustments | null;

  // History State
  history: (Adjustments | null)[];
  historyLabels: string[];
  historySteps: HistoryStep[];
  historyIndex: number;

  // Previews & Overlays
  finalPreviewUrl: string | null;
  uncroppedAdjustedPreviewUrl: string | null;
  interactivePatch: InteractivePatch | null;
  showOriginal: boolean;
  compareView: CompareView;
  splitPosition: number;
  originalPreview: { path: string; url: string | null } | null;

  // Analytics
  histogram: ChannelConfig | null;
  waveform: WaveformData | null;
  isWaveformVisible: boolean;
  scopeWhite: number;
  displayRevision: number;
  activeWaveformChannel: string;
  waveformHeight: number;

  // Interaction State
  isSliderDragging: boolean;
  speedEditTarget: RefObject<SpeedEditTarget | null> | null;
  isSpeedEditActive: boolean;
  zoom: number;
  displaySize: ImageDimensions;
  baseRenderSize: BaseRenderSize;
  originalSize: ImageDimensions;

  // Tools State
  isRotationActive: boolean;
  overlayMode: OverlayMode;
  overlayRotation: number;
  isStraightenActive: boolean;
  isAutoStraightening: boolean;
  isWbPickerActive: boolean;
  isRelightPickerActive: boolean;
  activeRelightLightId: string | null;
  activeCenterMarker: CenterMarker | null;
  mixerPickerProperty: HslMixerProperty | null;
  keyPickerMaskId: string | null;
  isGuidedPerspectiveActive: boolean;
  liveRotation: number | null;
  cropSessionSnapshot: { path: string | null; geometry: CropGeometry } | null;
  brushSettings: BrushSettings | null;

  // Masks & AI
  activeMaskContainerId: string | null;
  activeMaskId: string | null;
  activeAiPatchContainerId: string | null;
  activeAiSubMaskId: string | null;
  isMaskControlHovered: boolean;
  isMaskOverlayHidden: boolean;
  isMaskShapeDragging: boolean;
  isGeneratingAiMask: boolean;
  isGeneratingAi: boolean;
  aiDenoiseProgress: Record<string, number>;
  aiUpscaleProgress: Record<string, number>;
  aiShakeReductionProgress: Record<string, number>;
  isAIConnectorConnected: boolean;
  wgpuPhase: WgpuPhase;
  patchesSentToBackend: Map<string, unknown>;
  shownBoxes: Record<string, { from: string; box: SubjectBox }>;

  // Clipboard
  copiedSectionAdjustments: any | null;
  copiedMask: MaskContainer | null;
  copiedAdjustments: Adjustments | null;
  copiedAdjustmentsDefaults: Adjustments | null;
  imageDefaults: ImageDefaults | null;

  // Actions
  setEditor: (updater: Partial<EditorState> | ((state: EditorState) => Partial<EditorState>)) => void;
  pushHistory: (newAdjustments: Adjustments, label?: string) => void;
  undo: () => void;
  redo: () => void;
  resetHistory: (initialState: Adjustments, path?: string | null, withPersisted?: boolean) => void;
  stashHistory: () => void;
  goToHistoryIndex: (index: number) => void;
}

export const croppedImageSize = (
  image: { width: number; height: number } | null | undefined,
  orientationSteps: number | undefined,
  crop: Adjustments['crop'],
): ImageDimensions | null =>
  image?.width && image?.height ? getCroppedDimensions(image.width, image.height, orientationSteps || 0, crop) : null;

export const getZoomContentSize = (
  state: Pick<EditorState, 'originalSize' | 'adjustments'>,
  canvas: ImageDimensions | null = null,
): ImageDimensions =>
  canvas ??
  getCroppedDimensions(
    state.originalSize.width,
    state.originalSize.height,
    state.adjustments.orientationSteps || 0,
    state.adjustments.crop,
  );

export const getZoomPercent = (
  state: Pick<EditorState, 'originalSize' | 'adjustments' | 'displaySize'>,
  canvas: ImageDimensions | null = null,
): number => {
  const contentWidth = getZoomContentSize(state, canvas).width;
  return contentWidth > 0 && state.displaySize.width > 0
    ? (state.displaySize.width * getDevicePixelRatio()) / contentWidth
    : 1.0;
};

type StoredHistory = Pick<EditorState, 'history' | 'historyLabels' | 'historySteps' | 'historyIndex'>;

const MAX_HISTORY = 50;
const MAX_STORED_HISTORIES = 20;
const ORIGIN_STEP = 'origin';
const storedHistories = new Map<string, StoredHistory>();
const loadingSteps = new Set<string>();
let historyPath: string | null = null;
let historyGeneration = 0;
let pendingStep: string | null = null;

const freshHistory = (initialState: Adjustments): StoredHistory => ({
  history: [initialState],
  historyLabels: [''],
  historySteps: [{}],
  historyIndex: 0,
});

const restoreStoredHistory = (path: string, initialState: Adjustments): StoredHistory | null => {
  const stored = storedHistories.get(path);
  if (!stored || !isSameValue(stored.history[stored.historyIndex], initialState)) return null;
  storedHistories.delete(path);
  const history = [...stored.history];
  history[stored.historyIndex] = initialState;
  return { ...stored, history };
};

const persistedLabel = ({ kind, label, keys }: PersistedHistoryStep) => {
  if (label) {
    if (kind === 'snapshot') return i18n.t('editor.snapshots.historyLabel', { name: label });
    return kind === 'preset' ? `${i18n.t('editor.presets.types.preset')}: ${label}` : label;
  }
  switch (kind) {
    case 'paste':
      return i18n.t('contextMenus.editor.pasteAdjustments');
    case 'reset':
      return i18n.t('contextMenus.editor.resetAdjustments');
    case 'import':
      return i18n.t('editor.history.imported');
    default:
      return describeHistoryKeys(keys);
  }
};

const persistedStep = ({ id, at }: PersistedHistoryStep): HistoryStep => ({ id, time: at });

const indexOfStep = (steps: HistoryStep[], id: string | null) => (id ? steps.findIndex((step) => step.id === id) : -1);

const startHistory = () => {
  historyGeneration += 1;
  pendingStep = null;
};

const loadHistoryEntry = (index: number) => {
  const { history, historySteps } = useEditorStore.getState();
  const id = historySteps[index]?.id;
  const path = historyPath;
  if (history[index] || !id || !path) return;
  const key = `${path}\n${id}`;
  if (loadingSteps.has(key)) return;
  loadingSteps.add(key);
  invoke<unknown>(Invokes.HistoryState, { path, id })
    .then((loaded) => {
      if (historyPath !== path) return;
      const adjustments = adjustmentsFromMetadata(loaded);
      useEditorStore.setState((state) => {
        const at = indexOfStep(state.historySteps, id);
        if (at < 0 || state.history[at]) return state;
        const history = [...state.history];
        history[at] = adjustments;
        return { history };
      });
      if (pendingStep === id) {
        pendingStep = null;
        showHistoryEntry(indexOfStep(useEditorStore.getState().historySteps, id));
      }
    })
    .catch(() => {
      if (historyPath !== path) return;
      if (pendingStep === id) pendingStep = null;
      syncPersistedHistory(path, id);
    })
    .finally(() => loadingSteps.delete(key));
};

export const prefetchHistoryEntry = (index: number) => loadHistoryEntry(index);

const syncedHistory = (state: EditorState, steps: PersistedHistoryStep[], failedId: string): StoredHistory => {
  const live = new Set(steps.map((step) => step.id));
  live.delete(failedId);
  const first = indexOfStep(state.historySteps, steps[0]?.id ?? null);
  const originMoved = first < 0 || state.historySteps[first - 1]?.id !== ORIGIN_STEP;
  const synced: StoredHistory = { history: [], historyLabels: [], historySteps: [], historyIndex: 0 };
  state.historySteps.forEach((step, i) => {
    if (i === first && originMoved) {
      synced.history.push(null);
      synced.historyLabels.push('');
      synced.historySteps.push({ id: ORIGIN_STEP });
    }
    const isCurrent = i === state.historyIndex;
    const isLive =
      !step.id || live.has(step.id) || (step.id === ORIGIN_STEP && !originMoved && failedId !== ORIGIN_STEP);
    const isCached = !!state.history[i] && !(first >= 0 && i < first);
    if (!isCurrent && !isLive && !isCached) return;
    if (isCurrent) synced.historyIndex = synced.history.length;
    synced.history.push(state.history[i]);
    synced.historyLabels.push(state.historyLabels[i]);
    synced.historySteps.push(step);
  });
  return synced;
};

const syncPersistedHistory = (path: string, failedId: string) =>
  invoke<PersistedHistoryStep[]>(Invokes.HistoryList, { path })
    .catch((): PersistedHistoryStep[] => [])
    .then((steps) => {
      if (historyPath !== path) return;
      useEditorStore.setState((state) => syncedHistory(state, steps, failedId));
      if (indexOfStep(useEditorStore.getState().historySteps, pendingStep) < 0) pendingStep = null;
    });

const showHistoryEntry = (index: number) => {
  const { history, historySteps, historyIndex } = useEditorStore.getState();
  if (index < 0 || index >= history.length) return;
  const entry = history[index];
  if (!entry) {
    pendingStep = historySteps[index].id ?? null;
    loadHistoryEntry(index);
    return;
  }
  pendingStep = null;
  const undoneAt = Date.now();
  useEditorStore.setState({
    historyIndex: index,
    adjustments: entry,
    historySteps: historySteps.map((step, i) => (i > index && i <= historyIndex ? { ...step, undoneAt } : step)),
  });
  loadHistoryEntry(index - 1);
  loadHistoryEntry(index + 1);
};

const historyTarget = ({ historySteps, historyIndex }: EditorState) => {
  const pending = indexOfStep(historySteps, pendingStep);
  return pending >= 0 ? pending : historyIndex;
};

export const historyTimeline = (state: EditorState) => {
  const { historySteps: steps } = state;
  const target = historyTarget(state);
  return {
    current: target > 0 ? (steps[target].time ?? 0) : null,
    next: target < state.history.length - 1 ? (steps[target + 1].undoneAt ?? 0) : null,
    newest: steps[steps.length - 1]?.time ?? 0,
  };
};

const seedPersistedHistory = (path: string, base: Adjustments) => {
  const generation = historyGeneration;
  invoke<PersistedHistoryStep[]>(Invokes.HistoryList, { path })
    .then((steps) => {
      if (generation !== historyGeneration || steps.length === 0) return;
      useEditorStore.setState((state) => {
        if (state.history[0] !== base) return state;
        const history = [...steps.map(() => null), ...state.history];
        const historyLabels = ['', ...steps.map(persistedLabel), ...state.historyLabels.slice(1)];
        const historySteps = [{ id: ORIGIN_STEP }, ...steps.map(persistedStep), ...state.historySteps.slice(1)];
        const overflow = Math.max(0, history.length - MAX_HISTORY);
        return {
          history: history.slice(overflow),
          historyLabels: historyLabels.slice(overflow),
          historySteps: historySteps.slice(overflow),
          historyIndex: state.historyIndex + steps.length - overflow,
        };
      });
    })
    .catch((err) => console.error('Failed to load edit history:', err));
};

export const isAwaitingRecipe = (state: Pick<EditorState, 'selectedImage'>) =>
  !!state.selectedImage && !state.selectedImage.isReady && historyPath !== state.selectedImage.path;

export const debouncedSetHistory = debounce((newAdj: Adjustments, label?: string) => {
  useEditorStore.getState().pushHistory(newAdj, label);
}, 500);

const historyRecords = new WeakMap<Adjustments, HistoryRecord>();

export const markHistoryRecord = (adjustments: Adjustments, record: HistoryRecord) =>
  historyRecords.set(adjustments, record);

export const takeHistoryRecord = (adjustments: Adjustments) => {
  const record = historyRecords.get(adjustments);
  historyRecords.delete(adjustments);
  return record;
};

export const clearPersistedHistory = (path: string) => {
  debouncedSetHistory.flush();
  debouncedSave.flush();
  return invoke(Invokes.HistoryClear, { path })
    .then(() => {
      const { selectedImage, adjustments, resetHistory } = useEditorStore.getState();
      if (selectedImage?.path === path) resetHistory(adjustments, path);
    })
    .catch((err) => toast.error(i18n.t('editor.history.clearFailed', { err: String(err) })));
};

export const debouncedSave = debounce((path: string, adjustmentsToSave: Adjustments) => {
  invoke(Invokes.SaveMetadataAndUpdateThumbnail, {
    path,
    adjustments: adjustmentsToSave,
    ...takeHistoryRecord(adjustmentsToSave),
  }).catch((err) => {
    console.error('Auto-save failed:', err);
    toast.error(`Failed to save changes: ${err}`);
  });
}, 300);

type CanvasToolState = Pick<
  EditorState,
  'isWbPickerActive' | 'isRelightPickerActive' | 'activeCenterMarker' | 'mixerPickerProperty' | 'keyPickerMaskId'
>;

export const canvasToolState = (activeTool: Partial<CanvasToolState> = {}): CanvasToolState => ({
  isWbPickerActive: false,
  isRelightPickerActive: false,
  activeCenterMarker: null,
  mixerPickerProperty: null,
  keyPickerMaskId: null,
  ...activeTool,
});

export const useEditorStore = create<EditorState>((set, get) => ({
  selectedImage: null,
  adjustments: INITIAL_ADJUSTMENTS,
  previewOverride: null,
  ...freshHistory(INITIAL_ADJUSTMENTS),

  finalPreviewUrl: null,
  uncroppedAdjustedPreviewUrl: null,
  showOriginal: false,
  compareView: 'off',
  splitPosition: 0.5,
  originalPreview: null,
  histogram: null,
  waveform: null,
  isWaveformVisible: false,
  scopeWhite: 1,
  displayRevision: 0,
  activeWaveformChannel: 'luma',
  waveformHeight: 220,

  isSliderDragging: false,
  speedEditTarget: null,
  isSpeedEditActive: false,
  interactivePatch: null,
  activeMaskContainerId: null,
  activeMaskId: null,
  activeAiPatchContainerId: null,
  activeAiSubMaskId: null,

  zoom: 1,
  displaySize: { width: 0, height: 0 },
  baseRenderSize: { width: 0, height: 0, offsetX: 0, offsetY: 0, containerWidth: 0, containerHeight: 0 },
  originalSize: { width: 0, height: 0 },

  isRotationActive: false,
  overlayMode: 'thirds',
  overlayRotation: 0,
  isStraightenActive: false,
  isAutoStraightening: false,
  isWbPickerActive: false,
  isRelightPickerActive: false,
  activeRelightLightId: null,
  activeCenterMarker: null,
  mixerPickerProperty: null,
  keyPickerMaskId: null,
  isGuidedPerspectiveActive: false,
  liveRotation: null,
  cropSessionSnapshot: null,

  copiedSectionAdjustments: null,
  copiedMask: null,
  brushSettings: { size: 100, feather: 50, tool: ToolType.Brush },
  copiedAdjustments: null,
  copiedAdjustmentsDefaults: null,
  imageDefaults: null,

  isGeneratingAiMask: false,
  isAIConnectorConnected: false,
  isGeneratingAi: false,
  aiDenoiseProgress: {},
  aiUpscaleProgress: {},
  aiShakeReductionProgress: {},
  isMaskControlHovered: false,
  isMaskOverlayHidden: false,
  isMaskShapeDragging: false,
  wgpuPhase: 'hidden',
  patchesSentToBackend: new Map<string, unknown>(),
  shownBoxes: {},

  setEditor: (updater) => set((state) => (typeof updater === 'function' ? updater(state) : updater)),

  pushHistory: (newAdj, label) => {
    pendingStep = null;
    set((state) => {
      const newHistory = state.history.slice(0, state.historyIndex + 1);
      const newLabels = state.historyLabels.slice(0, state.historyIndex + 1);
      const newSteps = state.historySteps.slice(0, state.historyIndex + 1);
      newLabels.push(label || describeHistoryChange(state.history[state.historyIndex]!, newAdj));
      newHistory.push(newAdj);
      newSteps.push({ time: Date.now() });
      if (newHistory.length > MAX_HISTORY) {
        newHistory.shift();
        newLabels.shift();
        newSteps.shift();
      }
      return {
        history: newHistory,
        historyLabels: newLabels,
        historySteps: newSteps,
        historyIndex: newHistory.length - 1,
      };
    });
  },

  undo: () => {
    debouncedSetHistory.flush();
    showHistoryEntry(historyTarget(get()) - 1);
  },

  redo: () => {
    debouncedSetHistory.flush();
    showHistoryEntry(historyTarget(get()) + 1);
  },

  resetHistory: (initialState, path, withPersisted) => {
    startHistory();
    debouncedSetHistory.cancel();
    if (path !== undefined) historyPath = path;
    const restored = path ? restoreStoredHistory(path, initialState) : null;
    set((state) => ({
      ...(restored ?? freshHistory(initialState)),
      adjustments: initialState,
      ...(state.cropSessionSnapshot
        ? {
            cropSessionSnapshot: {
              path: state.selectedImage?.path ?? null,
              geometry: pickCropGeometry(initialState),
            },
          }
        : {}),
    }));
    if (withPersisted && path && !restored) seedPersistedHistory(path, initialState);
  },

  stashHistory: () => {
    debouncedSetHistory.flush();
    startHistory();
    if (!historyPath) return;
    const { history, historyLabels, historySteps, historyIndex } = get();
    storedHistories.delete(historyPath);
    if (history.length > 1) {
      storedHistories.set(historyPath, { history, historyLabels, historySteps, historyIndex });
      if (storedHistories.size > MAX_STORED_HISTORIES) {
        storedHistories.delete(storedHistories.keys().next().value!);
      }
    }
    historyPath = null;
  },

  goToHistoryIndex: (index) => {
    debouncedSetHistory.flush();
    showHistoryEntry(index);
  },
}));

useEditorStore.subscribe((state, previous) => {
  if (state.adjustments !== previous.adjustments) pendingStep = null;
});

export const canvasToolActive = (state: EditorState) =>
  state.isWbPickerActive ||
  state.isRelightPickerActive ||
  state.activeCenterMarker !== null ||
  state.mixerPickerProperty !== null ||
  state.keyPickerMaskId !== null ||
  state.isStraightenActive;

export const cancelCanvasTool = (): boolean => {
  const state = useEditorStore.getState();
  const isActive = canvasToolActive(state);
  if (isActive) state.setEditor({ ...canvasToolState(), isStraightenActive: false });
  return isActive;
};
