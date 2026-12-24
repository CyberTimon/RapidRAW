import { useEffect, useRef } from 'react';
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { Invokes } from '../types/invokes';
import { ImageFile, DEFAULT_MERGE_SETTINGS, MergeKind, MergePreview, MergeSettings } from '../types/library';
import { Panel, UiVisibility, PanelRegion, CollapsibleSectionsState } from '../types/ui';
import { WorkspaceState } from '../types/settings';
import { useEditorStore } from './useEditorStore';
import { pickCropGeometry } from '../utils/adjustments';

export type SwitcherPlacement = 'bottom' | 'right' | 'left' | 'top';

interface CropSectionsState {
  transform: boolean;
  lens: boolean;
}

interface ConfirmModalState {
  confirmOnEnter?: boolean;
  confirmText?: string;
  confirmVariant?: string;
  isOpen: boolean;
  message?: string;
  onConfirm?(): void;
  onSecondary?(): void;
  secondaryText?: string;
  title?: string;
}

interface CollageModalState {
  isOpen: boolean;
  sourceImages: Array<Pick<ImageFile, 'path'>>;
}

export interface FileDropTransferModalState {
  isOpen: boolean;
  sourcePaths: string[];
  destinationFolder: string;
}

export interface FileDropTransferMenuState {
  isOpen: boolean;
  sourcePaths: string[];
  destinationFolder: string;
  x: number;
  y: number;
}

export const CLOSED_FILE_DROP_TRANSFER_MODAL_STATE: FileDropTransferModalState = {
  isOpen: false,
  sourcePaths: [],
  destinationFolder: '',
};

export const CLOSED_FILE_DROP_TRANSFER_MENU_STATE: FileDropTransferMenuState = {
  isOpen: false,
  sourcePaths: [],
  destinationFolder: '',
  x: 0,
  y: 0,
};

export interface MergeModalState {
  error: string | null;
  isOpen: boolean;
  isProcessing: boolean;
  isUpdatingPreview: boolean;
  kind: MergeKind;
  preview: MergePreview | null;
  progressMessage: string | null;
  settings: MergeSettings;
  sourcePaths: Array<string>;
}

const CLOSED_MERGE_MODAL_STATE: MergeModalState = {
  error: null,
  isOpen: false,
  isProcessing: false,
  isUpdatingPreview: false,
  kind: 'panorama',
  preview: null,
  progressMessage: null,
  settings: DEFAULT_MERGE_SETTINGS.panorama,
  sourcePaths: [],
};

interface CullingModalState {
  isOpen: boolean;
  pathsToCull: Array<string>;
}

export type WorkspaceMode = 'photo' | 'video';
export type VideoLayout = 'landscape' | 'portrait';
export type LayoutSlot = WorkspaceMode | 'videoPortrait';

export const layoutSlot = (mode: WorkspaceMode, videoLayout: VideoLayout): LayoutSlot =>
  mode === 'video' && videoLayout === 'portrait' ? 'videoPortrait' : mode;

const PHOTO_PANELS: Panel[] = [
  Panel.Metadata,
  Panel.FolderTree,
  Panel.Export,
  Panel.Tethering,
  Panel.Adjustments,
  Panel.Crop,
  Panel.Masks,
  Panel.Ai,
  Panel.Presets,
  Panel.History,
];

const VIDEO_ONLY_PANELS: Panel[] = [Panel.MediaPool, Panel.Inspector, Panel.Effects, Panel.Captions, Panel.Mixer];

const VIDEO_PANELS: Panel[] = [
  Panel.MediaPool,
  Panel.FolderTree,
  Panel.Metadata,
  Panel.Export,
  Panel.Inspector,
  Panel.Adjustments,
  Panel.Crop,
  Panel.Masks,
  Panel.Ai,
  Panel.Presets,
  Panel.Effects,
  Panel.Captions,
  Panel.Mixer,
  Panel.History,
];

const PANEL_REGIONS: PanelRegion[] = ['leftTop', 'leftBottom', 'rightTop', 'rightBottom'];

const SIBLING_REGION: Record<PanelRegion, PanelRegion> = {
  leftTop: 'leftBottom',
  leftBottom: 'leftTop',
  rightTop: 'rightBottom',
  rightBottom: 'rightTop',
};

const DEFAULT_PANEL_DEFAULT_REGIONS: Partial<Record<Panel, PanelRegion>> = {
  [Panel.Metadata]: 'leftTop',
  [Panel.FolderTree]: 'leftTop',
  [Panel.Export]: 'leftTop',
  [Panel.MediaPool]: 'leftTop',
  [Panel.Captions]: 'leftTop',
  [Panel.Tethering]: 'leftTop',
  [Panel.Adjustments]: 'rightTop',
  [Panel.Crop]: 'rightTop',
  [Panel.Masks]: 'rightTop',
  [Panel.Ai]: 'rightTop',
  [Panel.Presets]: 'rightTop',
  [Panel.History]: 'rightTop',
  [Panel.Inspector]: 'rightTop',
  [Panel.Effects]: 'rightTop',
  [Panel.Mixer]: 'rightTop',
};

export const DEFAULT_PANEL_WIDTH = 350;
export const DEFAULT_PANEL_SECTION_HEIGHT = 450;
export const DEFAULT_BOTTOM_PANEL_HEIGHT = 144;
const MAX_DEFAULT_TIMELINE_HEIGHT = 320;
const DEFAULT_TIMELINE_SHARE = 0.38;
export const MIN_VIEWER_WIDTH = 280;
export const MAX_VIEWER_SHARE = 0.6;
export const DEFAULT_PORTRAIT_SPLIT = 0.5;
const MIN_PORTRAIT_SPLIT = 0.2;
const MAX_PORTRAIT_SPLIT = 0.8;
export const MAX_PANEL_WIDTH = 600;
export const MAX_TIMELINE_SHARE = 0.7;
const DEFAULT_FILMSTRIP_COLUMNS = 2;
export const MAX_FILMSTRIP_COLUMNS = 6;
const MIN_REOPENED_PANEL_WIDTH = 250;

export const isPortraitLayout = (state: Pick<UIState, 'workspaceMode' | 'videoLayout'>) =>
  layoutSlot(state.workspaceMode, state.videoLayout) === 'videoPortrait';

export const defaultTimelineHeight = () =>
  Math.min(MAX_DEFAULT_TIMELINE_HEIGHT, Math.round(window.innerHeight * DEFAULT_TIMELINE_SHARE));

export const clampPortraitSplit = (split: number) => Math.min(MAX_PORTRAIT_SPLIT, Math.max(MIN_PORTRAIT_SPLIT, split));

const videoArrangement = (saved?: WorkspaceState) => ({
  timelineHeight: saved?.timelineHeight || defaultTimelineHeight(),
  timelineCollapsed: saved?.timelineCollapsed ?? false,
  viewerWidth: saved?.viewerWidth ?? null,
  portraitSplit: clampPortraitSplit(saved?.portraitSplit ?? DEFAULT_PORTRAIT_SPLIT),
});

export const getReopenedPanelWidth = (width: number) =>
  width < MIN_REOPENED_PANEL_WIDTH ? DEFAULT_PANEL_WIDTH : width;

const defaultLayout = (mode: WorkspaceMode, isTetheringSupported: boolean) =>
  mode === 'video'
    ? {
        panelLayout: {
          leftTop: [Panel.MediaPool, Panel.Captions, Panel.FolderTree, Panel.Metadata, Panel.Export],
          leftBottom: [],
          rightTop: [
            Panel.Inspector,
            Panel.Adjustments,
            Panel.Crop,
            Panel.Masks,
            Panel.Ai,
            Panel.Presets,
            Panel.Effects,
            Panel.Mixer,
            Panel.History,
          ],
          rightBottom: [],
        },
        activePanels: { leftTop: Panel.MediaPool, leftBottom: null, rightTop: Panel.Inspector, rightBottom: null },
      }
    : {
        panelLayout: {
          leftTop: [Panel.Metadata, Panel.FolderTree, Panel.Export, ...(isTetheringSupported ? [Panel.Tethering] : [])],
          leftBottom: [],
          rightTop: [Panel.Adjustments, Panel.Crop, Panel.Masks, Panel.Ai, Panel.Presets, Panel.History],
          rightBottom: [],
        },
        activePanels: { leftTop: Panel.FolderTree, leftBottom: null, rightTop: Panel.Adjustments, rightBottom: null },
      };

export function reconcileWorkspace(
  savedWorkspace: WorkspaceState | undefined,
  isTetheringSupported: boolean,
  mode: WorkspaceMode = 'photo',
): WorkspaceState {
  const defaultPlacedPanels = (mode === 'video' ? VIDEO_PANELS : PHOTO_PANELS).filter(
    (p) => p !== Panel.Tethering || isTetheringSupported,
  );
  const allowedPanels = new Set(mode === 'video' ? defaultPlacedPanels : [...defaultPlacedPanels, Panel.Filmstrip]);

  const defaultWorkspace: WorkspaceState = {
    leftPanelWidth: DEFAULT_PANEL_WIDTH,
    rightPanelWidth: DEFAULT_PANEL_WIDTH,
    leftTopHeight: DEFAULT_PANEL_SECTION_HEIGHT,
    rightTopHeight: DEFAULT_PANEL_SECTION_HEIGHT,
    ...defaultLayout(mode, isTetheringSupported),
    panelSwitcherPlacement: {
      leftTop: 'bottom',
      leftBottom: 'bottom',
      rightTop: 'right',
      rightBottom: 'right',
    },
    filmstripColumns: DEFAULT_FILMSTRIP_COLUMNS,
    filmstripShowFileInfo: false,
    ...(mode === 'video' ? videoArrangement() : {}),
  };

  if (!savedWorkspace || !savedWorkspace.panelLayout) {
    return defaultWorkspace;
  }

  const seenPanels = new Set<Panel>();
  const sanitizedLayout: Record<PanelRegion, Panel[]> = {
    leftTop: [],
    leftBottom: [],
    rightTop: [],
    rightBottom: [],
  };

  PANEL_REGIONS.forEach((region) => {
    const list = savedWorkspace.panelLayout[region] || [];
    list.forEach((panel) => {
      if (allowedPanels.has(panel) && !seenPanels.has(panel)) {
        sanitizedLayout[region].push(panel);
        seenPanels.add(panel);
      }
    });
  });

  defaultPlacedPanels.forEach((panel) => {
    if (!seenPanels.has(panel)) {
      const targetRegion = DEFAULT_PANEL_DEFAULT_REGIONS[panel] || 'leftTop';
      sanitizedLayout[targetRegion].push(panel);
      seenPanels.add(panel);
    }
  });

  const sanitizedActive: Record<PanelRegion, Panel | null> = {
    leftTop: null,
    leftBottom: null,
    rightTop: null,
    rightBottom: null,
  };

  PANEL_REGIONS.forEach((region) => {
    const currentActive = savedWorkspace.activePanels?.[region];
    if (currentActive && sanitizedLayout[region].includes(currentActive)) {
      sanitizedActive[region] = currentActive;
    } else {
      sanitizedActive[region] = sanitizedLayout[region].length > 0 ? sanitizedLayout[region][0] : null;
    }
  });

  return {
    leftPanelWidth: savedWorkspace.leftPanelWidth || defaultWorkspace.leftPanelWidth,
    rightPanelWidth: savedWorkspace.rightPanelWidth || defaultWorkspace.rightPanelWidth,
    leftTopHeight: savedWorkspace.leftTopHeight || defaultWorkspace.leftTopHeight,
    rightTopHeight: savedWorkspace.rightTopHeight || defaultWorkspace.rightTopHeight,
    panelLayout: sanitizedLayout,
    activePanels: sanitizedActive,
    panelSwitcherPlacement: {
      ...defaultWorkspace.panelSwitcherPlacement,
      ...(savedWorkspace.panelSwitcherPlacement || {}),
    },
    filmstripColumns: Math.min(
      MAX_FILMSTRIP_COLUMNS,
      Math.max(1, savedWorkspace.filmstripColumns || DEFAULT_FILMSTRIP_COLUMNS),
    ),
    filmstripShowFileInfo: savedWorkspace.filmstripShowFileInfo ?? false,
    ...(mode === 'video' ? videoArrangement(savedWorkspace) : {}),
  };
}

export const isPanelVisible = (state: UIState, panel: Panel) =>
  (Object.keys(state.activePanels) as PanelRegion[]).some(
    (region) =>
      state.activePanels[region] === panel &&
      state.uiVisibility[region.startsWith('left') ? 'leftPanel' : 'rightPanel'],
  );

export const isFilmstripDocked = (state: UIState) =>
  PANEL_REGIONS.some((region) => state.panelLayout[region].includes(Panel.Filmstrip));

export const isPanelAvailable = (state: UIState, panel: Panel) => {
  if (panel === Panel.Filmstrip) return state.activeView === 'editor';
  if (VIDEO_ONLY_PANELS.includes(panel)) return state.workspaceMode === 'video';
  return true;
};

const WORKSPACE_KEYS = [
  'leftPanelWidth',
  'rightPanelWidth',
  'leftTopHeight',
  'rightTopHeight',
  'panelLayout',
  'activePanels',
  'panelSwitcherPlacement',
  'filmstripColumns',
  'filmstripShowFileInfo',
  'timelineHeight',
  'timelineCollapsed',
  'viewerWidth',
  'portraitSplit',
] as const;

type WorkspaceLayout = Pick<WorkspaceState, (typeof WORKSPACE_KEYS)[number]>;

const layoutOf = (source: WorkspaceLayout): WorkspaceLayout =>
  Object.fromEntries(
    WORKSPACE_KEYS.filter((key) => source[key] !== undefined).map((key) => [key, source[key]]),
  ) as WorkspaceLayout;

export const isLastOpenPanel = (state: UIState, side: 'left' | 'right') =>
  isPortraitLayout(state) &&
  state.uiVisibility[side === 'left' ? 'leftPanel' : 'rightPanel'] &&
  !state.uiVisibility[side === 'left' ? 'rightPanel' : 'leftPanel'];

export const toggleSidePanel = (side: 'left' | 'right') =>
  useUIStore.getState().setUI((state) => {
    if (isLastOpenPanel(state, side)) return {};
    const visibility = side === 'left' ? 'leftPanel' : 'rightPanel';
    const width = side === 'left' ? 'leftPanelWidth' : 'rightPanelWidth';
    const isOpening = !state.uiVisibility[visibility];
    return {
      uiVisibility: { ...state.uiVisibility, [visibility]: isOpening },
      [width]: isOpening ? getReopenedPanelWidth(state[width]) : state[width],
    };
  });

export const toggleBottomPanel = () =>
  useUIStore
    .getState()
    .setUI((state) => ({ uiVisibility: { ...state.uiVisibility, filmstrip: !state.uiVisibility.filmstrip } }));

export const toggleTimeline = () =>
  useUIStore.getState().setUI((state) => ({ timelineCollapsed: !state.timelineCollapsed }));

const SLOT_SETTINGS = {
  photo: 'workspace',
  video: 'videoWorkspace',
  videoPortrait: 'videoPortraitWorkspace',
} as const;

export const workspaceSettingsKey = (slot: LayoutSlot) => SLOT_SETTINGS[slot];

const applyWorkspace = (workspace: WorkspaceLayout): Partial<UIState> => ({
  ...layoutOf(workspace),
  activePanel: workspace.activePanels.rightTop || null,
  renderedPanel: workspace.activePanels.rightTop || null,
});

const switchSlot = (state: UIState, mode: WorkspaceMode, videoLayout: VideoLayout): Partial<UIState> => {
  const current = layoutSlot(state.workspaceMode, state.videoLayout);
  const target = layoutSlot(mode, videoLayout);
  if (current === target) return { workspaceMode: mode, videoLayout };
  const storedWorkspaces = { ...state.storedWorkspaces, [current]: layoutOf(state) };
  const next = storedWorkspaces[target] ?? reconcileWorkspace(undefined, false, mode);
  const { leftPanel, rightPanel } = state.uiVisibility;
  const reopen = target === 'videoPortrait' && !leftPanel && !rightPanel;
  return {
    ...applyWorkspace(next),
    ...(reopen && {
      uiVisibility: { ...state.uiVisibility, rightPanel: true },
      rightPanelWidth: getReopenedPanelWidth(next.rightPanelWidth),
    }),
    workspaceMode: mode,
    videoLayout,
    storedWorkspaces,
  };
};

export const usableActivePanel = (state: UIState) =>
  state.activePanel && isPanelAvailable(state, state.activePanel) ? state.activePanel : null;

export const getRegionActivePanel = (state: UIState, region: PanelRegion) => {
  const panels = state.panelLayout[region];
  const active = state.activePanels[region];
  const index = active ? panels.indexOf(active) : -1;
  if (active && index >= 0 && isPanelAvailable(state, active)) return active;
  const candidates = index < 0 ? panels : [...panels.slice(index + 1), ...panels.slice(0, index).reverse()];
  const preferred = state.workspaceMode === 'video' && panels.includes(Panel.Inspector) ? [Panel.Inspector] : [];
  return [...preferred, ...candidates].find((panel) => isPanelAvailable(state, panel)) ?? null;
};

const removePanelFromLayout = (state: UIState, panel: Panel) => {
  const layout = Object.fromEntries(
    PANEL_REGIONS.map((region) => [region, state.panelLayout[region].filter((p) => p !== panel)]),
  ) as Record<PanelRegion, Panel[]>;
  const active = { ...state.activePanels };
  const fromRegion = PANEL_REGIONS.find((region) => state.panelLayout[region].includes(panel));
  let revealedPanel: Panel | null = null;
  if (fromRegion && active[fromRegion] === panel) {
    const original = state.panelLayout[fromRegion];
    const index = original.indexOf(panel);
    revealedPanel = original[index + 1] ?? original[index - 1] ?? null;
    active[fromRegion] = revealedPanel;
  }
  return { layout, active, fromRegion, revealedPanel };
};

const resolveGlobalPanel = (current: Panel | null, displaced: Panel | null, panel: Panel) => {
  if (panel !== Panel.Filmstrip) return panel;
  return displaced === current ? null : current;
};

interface PlacePanelOptions {
  index?: number;
  split?: boolean;
  placement?: SwitcherPlacement | null;
}

const placePanel = (
  state: UIState,
  panel: Panel,
  region: PanelRegion,
  { index = Number.MAX_SAFE_INTEGER, split = false, placement = null }: PlacePanelOptions,
) => {
  const { layout, active, fromRegion, revealedPanel } = removePanelFromLayout(state, panel);
  const placements = { ...state.panelSwitcherPlacement };

  const sibling = SIBLING_REGION[region];
  if (split && layout[region].length > 0 && layout[sibling].length === 0) {
    [layout[region], layout[sibling]] = [layout[sibling], layout[region]];
    [active[region], active[sibling]] = [active[sibling], active[region]];
    [placements[region], placements[sibling]] = [placements[sibling], placements[region]];
  }

  const displacedPanel = active[region];
  layout[region].splice(Math.max(0, Math.min(index, layout[region].length)), 0, panel);
  active[region] = panel;
  if (placement) placements[region] = placement;

  const globalPanel =
    resolveGlobalPanel(state.activePanel, displacedPanel, panel) ?? (fromRegion !== region ? revealedPanel : null);
  return {
    panelLayout: layout,
    activePanels: active,
    panelSwitcherPlacement: placements,
    activeLayoutDragItem: null,
    activePanel: globalPanel,
    renderedPanel: globalPanel,
  };
};

export interface UIState {
  activeView: string;
  isFullScreen: boolean;
  isWindowFullScreen: boolean;
  isViewerOpen: boolean;
  isInstantTransition: boolean;
  isLayoutReady: boolean;
  uiVisibility: UiVisibility;
  isLibraryExportPanelVisible: boolean;
  isSettingsOpen: boolean;
  settingsCategory: string | null;
  workspaceMode: WorkspaceMode;
  videoLayout: VideoLayout;
  storedWorkspaces: Record<LayoutSlot, WorkspaceLayout | null>;
  enterWorkspace: (mode: WorkspaceMode) => void;
  setVideoLayout: (layout: VideoLayout) => void;
  loadWorkspaces: (workspaces: Record<LayoutSlot, WorkspaceLayout | null>) => void;

  leftPanelWidth: number;
  rightPanelWidth: number;
  bottomPanelHeight: number;
  timelineHeight: number;
  viewerWidth: number | null;
  portraitSplit: number;
  timelineCollapsed: boolean;
  leftTopHeight: number;
  rightTopHeight: number;
  filmstripColumns: number;
  filmstripShowFileInfo: boolean;
  compactEditorPanelHeightOverride: number | null;

  panelLayout: Record<PanelRegion, Panel[]>;
  activePanels: Record<PanelRegion, Panel | null>;
  activeLayoutDragItem: Panel | null;
  setLayoutDragItem: (panel: Panel | null) => void;
  dropPanel: (
    panel: Panel,
    target: { region: PanelRegion; split: boolean; placement: SwitcherPlacement | null },
  ) => void;
  movePanelToIndex: (panel: Panel, toRegion: PanelRegion, index: number) => void;
  dockFilmstripToBottom: () => void;
  setActivePanel: (region: PanelRegion, panel: Panel | null) => void;

  panelSwitcherPlacement: Record<PanelRegion, SwitcherPlacement>;

  activePanel: Panel | null;
  renderedPanel: Panel | null;
  panelRequest: number;
  slideDirection: number;
  collapsibleSectionsState: CollapsibleSectionsState;
  isColorGradingExpanded: boolean;
  isColorMixerExpanded: boolean;
  cropSectionsState: CropSectionsState;

  isCreateFolderModalOpen: boolean;
  isRenameFolderModalOpen: boolean;
  isRenameFileModalOpen: boolean;
  renameTargetPaths: Array<string>;
  isImportModalOpen: boolean;
  isCopyPasteSettingsModalOpen: boolean;
  importTargetFolder: string | null;
  importSourcePaths: Array<string>;
  folderActionTarget: string | null;

  isCreateAlbumModalOpen: boolean;
  isCreateAlbumGroupModalOpen: boolean;
  isRenameAlbumModalOpen: boolean;
  albumActionTarget: string | null;

  confirmModalState: ConfirmModalState;
  mergeModalState: MergeModalState;
  cullingModalState: CullingModalState;
  collageModalState: CollageModalState;
  fileDropTransferMenuState: FileDropTransferMenuState;
  fileDropTransferModalState: FileDropTransferModalState;
  openModals: number;

  setUI: (updater: Partial<UIState> | ((state: UIState) => Partial<UIState>)) => void;
  setPanel: (panel: Panel | null) => void;
  customEscapeHandler: (() => void) | null;
  setCustomEscapeHandler: (handler: (() => void) | null) => void;
  imageSelectHandler: ((path: string, openInEditor?: boolean) => void) | null;
  setImageSelectHandler: (handler: ((path: string, openInEditor?: boolean) => void) | null) => void;
  libraryRefreshHandler: (() => Promise<void>) | null;
  setLibraryRefreshHandler: (handler: (() => Promise<void>) | null) => void;
  searchFocusRequest: number;
  requestSearchFocus: () => void;
  toggleFullScreen: () => void;
  toggleViewerWindow: () => void;
  resetWorkspaceLayout: (isTetheringSupported?: boolean) => WorkspaceState;
}

export const useUIStore = create<UIState>((set, get) => ({
  activeView: 'library',
  isFullScreen: false,
  isWindowFullScreen: false,
  isViewerOpen: false,
  isInstantTransition: false,
  isLayoutReady: false,
  uiVisibility: { filmstrip: true, leftPanel: true, rightPanel: true, quickFilter: false },
  isLibraryExportPanelVisible: false,
  isSettingsOpen: false,
  settingsCategory: null,
  workspaceMode: 'photo',
  videoLayout: 'landscape',
  storedWorkspaces: { photo: null, video: null, videoPortrait: null },

  leftPanelWidth: DEFAULT_PANEL_WIDTH,
  rightPanelWidth: DEFAULT_PANEL_WIDTH,
  bottomPanelHeight: DEFAULT_BOTTOM_PANEL_HEIGHT,
  timelineHeight: defaultTimelineHeight(),
  viewerWidth: null,
  portraitSplit: DEFAULT_PORTRAIT_SPLIT,
  timelineCollapsed: false,
  leftTopHeight: DEFAULT_PANEL_SECTION_HEIGHT,
  rightTopHeight: DEFAULT_PANEL_SECTION_HEIGHT,
  filmstripColumns: DEFAULT_FILMSTRIP_COLUMNS,
  filmstripShowFileInfo: false,
  compactEditorPanelHeightOverride: null,

  panelLayout: {
    leftTop: [Panel.Metadata, Panel.FolderTree, Panel.Export],
    leftBottom: [],
    rightTop: [Panel.Adjustments, Panel.Crop, Panel.Masks, Panel.Ai, Panel.Presets, Panel.History],
    rightBottom: [],
  },
  activePanels: {
    leftTop: Panel.FolderTree,
    leftBottom: null,
    rightTop: Panel.Adjustments,
    rightBottom: null,
  },
  activeLayoutDragItem: null,

  panelSwitcherPlacement: {
    leftTop: 'bottom',
    leftBottom: 'bottom',
    rightTop: 'right',
    rightBottom: 'right',
  },

  activePanel: Panel.Adjustments,
  renderedPanel: Panel.Adjustments,
  panelRequest: 0,
  slideDirection: 1,
  collapsibleSectionsState: { basic: true, color: false, curves: true, details: false, effects: false },
  isColorGradingExpanded: false,
  isColorMixerExpanded: false,
  cropSectionsState: { transform: false, lens: false },

  isCreateFolderModalOpen: false,
  isRenameFolderModalOpen: false,
  isRenameFileModalOpen: false,
  renameTargetPaths: [],
  isImportModalOpen: false,
  isCopyPasteSettingsModalOpen: false,
  importTargetFolder: null,
  importSourcePaths: [],
  folderActionTarget: null,
  isCreateAlbumModalOpen: false,
  isCreateAlbumGroupModalOpen: false,
  isRenameAlbumModalOpen: false,
  albumActionTarget: null,

  confirmModalState: { isOpen: false },
  mergeModalState: CLOSED_MERGE_MODAL_STATE,
  cullingModalState: { isOpen: false, pathsToCull: [] },
  collageModalState: { isOpen: false, sourceImages: [] },
  fileDropTransferMenuState: CLOSED_FILE_DROP_TRANSFER_MENU_STATE,
  fileDropTransferModalState: CLOSED_FILE_DROP_TRANSFER_MODAL_STATE,
  openModals: 0,

  setUI: (updater) => set((state) => (typeof updater === 'function' ? updater(state) : updater)),

  setLayoutDragItem: (panel) => set({ activeLayoutDragItem: panel }),

  dropPanel: (panel, { region, split, placement }) =>
    set((state) => {
      const currentIndex = state.panelLayout[region].indexOf(panel);
      return placePanel(state, panel, region, {
        index: !split && currentIndex >= 0 ? currentIndex : undefined,
        split,
        placement,
      });
    }),

  movePanelToIndex: (panel, toRegion, index) => set((state) => placePanel(state, panel, toRegion, { index })),

  dockFilmstripToBottom: () =>
    set((state) => {
      const { layout, active, revealedPanel } = removePanelFromLayout(state, Panel.Filmstrip);
      const globalPanel = state.activePanel ?? revealedPanel;
      return {
        panelLayout: layout,
        activePanels: active,
        activeLayoutDragItem: null,
        activePanel: globalPanel,
        renderedPanel: globalPanel,
        uiVisibility: { ...state.uiVisibility, filmstrip: true },
      };
    }),

  setActivePanel: (region, panel) =>
    set((state) => {
      if (!panel) return state;
      const globalPanel = resolveGlobalPanel(state.activePanel, state.activePanels[region], panel);
      const updates: Partial<UIState> = {
        activePanels: { ...state.activePanels, [region]: panel },
        activePanel: globalPanel,
        renderedPanel: globalPanel,
      };

      const isLeft = region === 'leftTop' || region === 'leftBottom';
      const isRight = region === 'rightTop' || region === 'rightBottom';

      if (isLeft && !state.uiVisibility.leftPanel) {
        updates.uiVisibility = { ...state.uiVisibility, leftPanel: true };
        if (state.leftPanelWidth < DEFAULT_PANEL_WIDTH) {
          updates.leftPanelWidth = DEFAULT_PANEL_WIDTH;
        }
      }

      if (isRight && !state.uiVisibility.rightPanel) {
        updates.uiVisibility = { ...state.uiVisibility, rightPanel: true };
        if (state.rightPanelWidth < DEFAULT_PANEL_WIDTH) {
          updates.rightPanelWidth = DEFAULT_PANEL_WIDTH;
        }
      }

      return updates;
    }),

  setPanel: (panelId) => {
    const state = get();
    if (!panelId) return;

    let targetRegion: PanelRegion | null = null;
    for (const region of Object.keys(state.panelLayout) as PanelRegion[]) {
      if (state.panelLayout[region].includes(panelId)) {
        targetRegion = region;
        break;
      }
    }
    if (!targetRegion) return;
    state.setActivePanel(targetRegion, panelId);
    set((current) => ({ panelRequest: current.panelRequest + 1 }));
  },

  toggleFullScreen: () => {
    const { isFullScreen } = get();
    const { zoom, selectedImage } = useEditorStore.getState();

    const isNotFitToScreen = Math.abs(zoom - 1) > 0.01;
    set({ isInstantTransition: isNotFitToScreen });

    if (isFullScreen) {
      set({ isFullScreen: false });
    } else {
      if (!selectedImage) return;
      set({ isFullScreen: true });
    }

    if (isNotFitToScreen) {
      setTimeout(() => set({ isInstantTransition: false }), 100);
    }
  },

  toggleViewerWindow: () => {
    if (get().isViewerOpen) {
      set({ isViewerOpen: false });
      invoke(Invokes.CloseViewerWindow).catch(console.error);
      return;
    }
    invoke(Invokes.OpenViewerWindow, { title: i18n.t('editor.viewer.windowTitle') })
      .then(() => set({ isViewerOpen: true }))
      .catch((err) => toast.error(i18n.t('editor.viewer.openFailed', { error: String(err) })));
  },

  enterWorkspace: (mode) =>
    set((state) => (state.workspaceMode === mode ? state : switchSlot(state, mode, state.videoLayout))),

  setVideoLayout: (layout) =>
    set((state) => (state.videoLayout === layout ? state : switchSlot(state, state.workspaceMode, layout))),

  loadWorkspaces: (workspaces) =>
    set((state) => {
      const current = workspaces[layoutSlot(state.workspaceMode, state.videoLayout)];
      return { storedWorkspaces: workspaces, ...(current ? layoutOf(current) : {}) };
    }),

  resetWorkspaceLayout: (isTetheringSupported = false) => {
    const { workspaceMode } = get();
    const defaultWorkspace = reconcileWorkspace(undefined, isTetheringSupported, workspaceMode);
    set({
      leftPanelWidth: defaultWorkspace.leftPanelWidth,
      rightPanelWidth: defaultWorkspace.rightPanelWidth,
      leftTopHeight: defaultWorkspace.leftTopHeight,
      rightTopHeight: defaultWorkspace.rightTopHeight,
      panelLayout: defaultWorkspace.panelLayout,
      activePanels: defaultWorkspace.activePanels,
      panelSwitcherPlacement: defaultWorkspace.panelSwitcherPlacement,
      filmstripColumns: defaultWorkspace.filmstripColumns,
      filmstripShowFileInfo: defaultWorkspace.filmstripShowFileInfo,
      ...(workspaceMode === 'video' ? videoArrangement() : {}),
      uiVisibility: { filmstrip: true, leftPanel: true, rightPanel: true, quickFilter: false },
      activePanel: defaultWorkspace.activePanels.rightTop || null,
      renderedPanel: defaultWorkspace.activePanels.rightTop || null,
    });
    return defaultWorkspace;
  },

  customEscapeHandler: null,
  setCustomEscapeHandler: (handler) => set({ customEscapeHandler: handler }),
  imageSelectHandler: null,
  setImageSelectHandler: (handler) => set({ imageSelectHandler: handler }),
  libraryRefreshHandler: null,
  setLibraryRefreshHandler: (handler) => set({ libraryRefreshHandler: handler }),
  searchFocusRequest: 0,
  requestSearchFocus: () => set((state) => ({ searchFocusRequest: state.searchFocusRequest + 1 })),
}));

useUIStore.subscribe((state, prev) => {
  if (state.activePanel === prev.activePanel) return;
  const { selectedImage, adjustments, setEditor } = useEditorStore.getState();
  if (state.activePanel === Panel.Crop) {
    setEditor({
      cropSessionSnapshot: { path: selectedImage?.path ?? null, geometry: pickCropGeometry(adjustments) },
    });
  } else if (prev.activePanel === Panel.Crop) {
    setEditor({ cropSessionSnapshot: null });
  }
});

export const openMergeModal = (kind: MergeKind, sourcePaths: Array<string>) => {
  useUIStore.getState().setUI({
    mergeModalState: {
      ...CLOSED_MERGE_MODAL_STATE,
      isOpen: true,
      kind,
      settings: DEFAULT_MERGE_SETTINGS[kind],
      sourcePaths,
    },
  });
};

export const closeMergeModal = () => {
  useUIStore.getState().setUI({ mergeModalState: CLOSED_MERGE_MODAL_STATE });
  invoke(Invokes.DiscardMerge).catch((err) => console.error('Failed to discard the merge:', err));
};

const MODAL_FADE_MS = 300;

const countModal = (change: number) => useUIStore.setState((state) => ({ openModals: state.openModals + change }));

const modalClosers: Array<{ current: () => void }> = [];

export const closeTopModal = () => {
  const top = modalClosers.at(-1);
  top?.current();
  return top !== undefined;
};

const closeModalOnEscape = (event: KeyboardEvent) => {
  if (event.key !== 'Escape' || modalClosers.length === 0) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  if (!event.repeat) closeTopModal();
};

export const useModalGate = (isOpen: boolean, onClose: () => void) => {
  const closer = useRef(onClose);
  closer.current = onClose;
  useEffect(() => {
    if (!isOpen) return;
    countModal(1);
    modalClosers.push(closer);
    if (modalClosers.length === 1) document.addEventListener('keydown', closeModalOnEscape, true);
    return () => {
      modalClosers.splice(modalClosers.lastIndexOf(closer), 1);
      if (modalClosers.length === 0) document.removeEventListener('keydown', closeModalOnEscape, true);
      setTimeout(() => countModal(-1), MODAL_FADE_MS);
    };
  }, [isOpen]);
};

export const showPanel = (panel: Panel) => {
  const ui = useUIStore.getState();
  if (isPanelAvailable(ui, panel)) ui.setPanel(panel);
};

export const releaseEscapeHandler = (handler: () => void) => {
  const ui = useUIStore.getState();
  if (ui.customEscapeHandler === handler) ui.setCustomEscapeHandler(null);
};
