import type { CopyPasteSettings, InpaintMode } from '../utils/adjustments';
import type { WhiteBalanceMode } from '../utils/whiteBalance';
import type { ExportPreset } from './export';
import type { KeywordSet } from './organize';
import type { FilterCriteria, SortCriteria, SortDirection } from './library';
import type { CollapsibleSectionsState, Panel, PanelRegion, UiVisibility } from './ui';
import type { CustomVideoExportPreset, MediaPoolView, SavedVideoExport } from './video';

export enum ExifOverlay {
  Off = 'off',
  Hover = 'hover',
  Always = 'always',
}

type FolderSortKey = 'name' | 'modified' | 'created' | 'imageCount';

export interface FolderTreeSort {
  key: FolderSortKey;
  order: SortDirection;
}

export enum Theme {
  Arctic = 'arctic',
  Blue = 'blue',
  Dark = 'dark',
  Grey = 'grey',
  Light = 'light',
  MutedGreen = 'muted-green',
  Sepia = 'sepia',
  Snow = 'snow',
  System = 'system',
}

export enum ThumbnailAspectRatio {
  Cover = 'cover',
  Contain = 'contain',
  Justified = 'justified',
}

export interface WorkspaceState {
  leftPanelWidth: number;
  rightPanelWidth: number;
  leftTopHeight: number;
  rightTopHeight: number;
  panelLayout: Record<PanelRegion, Panel[]>;
  activePanels: Record<PanelRegion, Panel | null>;
  panelSwitcherPlacement: Record<PanelRegion, 'left' | 'right' | 'top' | 'bottom'>;
  filmstripColumns: number;
  filmstripShowFileInfo: boolean;
  timelineHeight?: number;
  timelineCollapsed?: boolean;
  viewerWidth?: number | null;
  portraitSplit?: number;
}

export interface CustomAspectRatio {
  width: number;
  height: number;
}

export enum EditInMode {
  Original = 'original',
  Rendered = 'rendered',
}

export interface EditInApp {
  name: string;
  path: string;
  args: string;
  mode: EditInMode;
}

export type GroupPreference = 'jpeg' | 'raw';

export type GroupingMode = 'off' | GroupPreference;

export interface LastImportSettings {
  filenameTemplate?: string;
  organizeByDate?: boolean;
  dateFolderFormat?: string;
}

export type CompareView = 'off' | 'vertical' | 'horizontal' | 'sideBySide';

export type CompareMode = 'toggle' | Exclude<CompareView, 'off'>;

export type SliderResetTarget = 'neutral' | 'defaults';

export interface Camera {
  make: string;
  model: string;
}

export interface CameraDefaults extends Camera {
  presetId?: string | null;
}

export type DefaultsSource = 'factory' | 'allCameras' | 'camera';

export interface DevelopDefaultsSettings {
  presetId?: string | null;
  cameraMatch?: boolean;
  autoLensCorrection?: boolean;
  applyToNonRaw?: boolean;
  cameras?: CameraDefaults[];
}

export interface AppSettings {
  aiCacheLimitGb?: number;
  aiMapsCacheLimitGb?: number;
  aiUpscaleCacheLimitGb?: number;
  aiShakeReductionCacheLimitGb?: number;
  thumbnailCacheLimitGb?: number;
  videoCacheLimitGb?: number;
  aiConnectorAddress?: string;
  aiGpuAcceleration?: boolean;
  aiInpaintMode?: InpaintMode;
  aiProvider?: string;
  decorations?: any;
  editorPreviewResolution?: number;
  smallThumbnailResolution?: number;
  mediumThumbnailResolution?: number;
  enableZoomHifi?: boolean;
  useFullDpiRendering?: boolean;
  uiScale?: number;
  highResZoomMultiplier?: number;
  enableLivePreviews?: boolean;
  livePreviewQuality?: string;
  exportWorkerThreads?: number;
  exportMemoryLimit?: number;
  enableAiTagging?: boolean;
  customAiTags?: string[];
  filterCriteria?: FilterCriteria;
  libraryFilter?: Array<string>;
  lastFolderState?: any;
  pinnedFolders?: any;
  lastRootPath: string | null;
  rootFolders?: string[];
  libraryViewMode?: LibraryViewMode;
  sortCriteria?: SortCriteria;
  theme: Theme;
  thumbnailSize?: ThumbnailSize;
  thumbnailAspectRatio?: ThumbnailAspectRatio;
  uiVisibility?: UiVisibility;
  rawHighlightCompression?: number;
  processingBackend?: string;
  rawDecoding?: string;
  linuxGpuOptimization?: boolean;
  exportPresets?: ExportPreset[];
  myLenses?: any;
  customAspectRatios?: CustomAspectRatio[];
  lastImportSettings?: LastImportSettings;
  editInApps?: EditInApp[];
  adjustmentLayout?: AdjustmentLayout;
  enableFolderImageCounts?: boolean;
  displayEditIcon?: boolean;
  removeHotPixels?: boolean;
  enableXmpSync?: boolean;
  createXmpIfMissing?: boolean;
  isWaveformVisible?: boolean;
  waveformHeight?: number;
  activeWaveformChannel?: string;
  useWgpuRenderer?: boolean;
  editorNeutralGreyBg?: boolean;
  canvasInputMode?: 'mouse' | 'trackpad';
  compareMode?: CompareMode;
  whiteBalanceMode?: WhiteBalanceMode;
  zoomSpeedMultiplier?: number;
  zoomPhotoToPixelClick?: boolean;
  keybinds?: { [action: string]: string[] };
  speedEditAdjustments?: string[];
  enableBaselineExposure?: boolean;
  baselineExposure?: number;
  compensateHighlightPreservation?: boolean;
  hdrDisplay?: boolean;
  gainMapMode?: 'auto' | 'never';
  displayColorMode?: 'auto' | 'off' | 'custom';
  displayIccProfile?: string | null;
  wideGamutPreview?: boolean;
  tonemapperOverrideEnabled?: boolean;
  defaultRawTonemapper?: string;
  defaultNonRawTonemapper?: string;
  copyPasteSettings?: CopyPasteSettings;
  developDefaults?: DevelopDefaultsSettings;
  sliderResetTarget?: SliderResetTarget;
  enableFocusMode?: boolean;
  enableToolFocusMode?: boolean;
  hideCollapsedPanels?: boolean;
  checkForUpdates?: boolean;
  openTreeSections?: string[];
  folderIcons?: Record<string, string>;
  targetAlbumId?: string | null;
  exifOverlay?: ExifOverlay;
  language?: string;
  fontFamily?: string;
  folderTreeSort?: FolderTreeSort;
  taggingShortcuts?: string[];
  libraryDisplayMode?: LibraryDisplayMode;
  cullingSlots?: number;
  grouping?: GroupingMode;
  requireMatchingExif?: boolean;
  groupEditedFiles?: boolean;
  groupPreferredType?: GroupPreference; // legacy
  alwaysDecodeRawThumbnails?: boolean;
  workspace?: WorkspaceState;
  videoWorkspace?: WorkspaceState;
  videoPortraitWorkspace?: WorkspaceState;
  videoLayout?: 'landscape' | 'portrait';
  videoExport?: Partial<SavedVideoExport>;
  videoExportPresets?: Array<CustomVideoExportPreset>;
  videoMediaPool?: Partial<MediaPoolView>;
  immich?: ImmichSettings;
  keywordSets?: KeywordSet[];
  activeKeywordSet?: number;
}

export enum LibraryViewMode {
  Flat = 'flat',
  Recursive = 'recursive',
}

export enum LibraryDisplayMode {
  Grid = 'grid',
  Cull = 'cull',
  List = 'list',
}

export enum ThumbnailSize {
  ExtraLarge = 'extraLarge',
  Large = 'large',
  Medium = 'medium',
  SmallMedium = 'smallMedium',
  Small = 'small',
  ExtraSmall = 'extraSmall',
}

export const THUMBNAIL_SIZE_STEPS: Array<{ id: ThumbnailSize; size: number }> = [
  { id: ThumbnailSize.ExtraSmall, size: 120 },
  { id: ThumbnailSize.Small, size: 160 },
  { id: ThumbnailSize.SmallMedium, size: 200 },
  { id: ThumbnailSize.Medium, size: 240 },
  { id: ThumbnailSize.Large, size: 320 },
  { id: ThumbnailSize.ExtraLarge, size: 400 },
];

export interface AdjustmentLayout {
  collapsedTools?: string[];
  hiddenSections?: string[];
  hiddenTools?: string[];
  openSections?: Partial<CollapsibleSectionsState>;
  sectionOrder?: string[];
  toolOrder?: Record<string, string[]>;
}

export interface ImmichSettings {
  serverUrl: string;
  cacheLimitGb: number;
  exportAlbum: string;
  exportWithOriginal: boolean;
}
