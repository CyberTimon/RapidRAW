export enum RawStatus {
  NonRawOnly = 'nonRawOnly',
  RawOnly = 'rawOnly',
}

export enum SortDirection {
  Ascending = 'asc',
  Descending = 'desc',
}

export const EditedStatus = {
  All: 'all',
  EditedOnly: 'editedOnly',
  UneditedOnly: 'uneditedOnly',
} as const;

export type EditedStatus = (typeof EditedStatus)[keyof typeof EditedStatus];

export const ImageFlag = {
  Pick: 'pick',
  Reject: 'reject',
} as const;

export type ImageFlag = (typeof ImageFlag)[keyof typeof ImageFlag];

export const FlagStatus = {
  All: 'all',
  Picked: 'picked',
  ExcludeRejected: 'excludeRejected',
  Rejected: 'rejected',
} as const;

export type FlagStatus = (typeof FlagStatus)[keyof typeof FlagStatus];

export type RatingOperator = 'gte' | 'eq' | 'lte';

export const RATING_OPERATORS = {
  lte: {
    symbol: '≤',
    next: 'eq',
    labelKey: 'library.header.viewOptions.ratingOperator.lte',
    suffixKey: 'library.filters.rating.andDownSuffix',
  },
  eq: {
    symbol: '=',
    next: 'gte',
    labelKey: 'library.header.viewOptions.ratingOperator.eq',
    suffixKey: 'library.filters.rating.onlySuffix',
  },
  gte: {
    symbol: '≥',
    next: 'lte',
    labelKey: 'library.header.viewOptions.ratingOperator.gte',
    suffixKey: 'library.filters.rating.andUpSuffix',
  },
} as const;

export interface FilterCriteria {
  colors: Array<string>;
  rating: number;
  ratingOperator?: RatingOperator;
  rawStatus: RawStatus;
  editedStatus?: EditedStatus;
  flagStatus?: FlagStatus;
  noKeywords?: boolean;
  editedSinceExport?: boolean;
}

export interface Folder {
  children: any;
  id?: string | undefined;
  name?: string | undefined;
  imageCount?: number;
}

export type ExifSortValues = [string | null, number | null, number | null, number | null, number | null];

export interface ImageFile {
  is_edited: boolean;
  modified: number;
  path: string;
  rating: number;
  flag: ImageFlag | null;
  label: string | null;
  keywords: Array<Array<string>>;
  from_ai: Array<Array<string>>;
  exif?: { [key: string]: string } | null;
  is_virtual_copy?: boolean;
  is_cloud_placeholder?: boolean;
  is_raw: boolean;
  is_video?: boolean;
  is_video_project?: boolean;
  group_id?: string | null;
  needs_ai: boolean;
  is_offline?: boolean;
}

export interface LibrarySection {
  title: string;
  images: ImageFile[];
  bestPath?: string;
}

export interface SortCriteria {
  key: string;
  label?: string;
  order: string;
}

export interface SupportedTypes {
  nonRaw: Array<string>;
  raw: Array<string>;
  video: Array<string>;
  audio: Array<string>;
  videoProject: Array<string>;
}

export interface Progress {
  completed?: number;
  current?: number;
  stage?: string;
  total: number;
}

type PanoramaProjection = 'perspective' | 'cylindrical' | 'spherical';

export type PanoramaProjectionMode = 'auto' | PanoramaProjection;

export type MergeKind = 'panorama' | 'hdr' | 'focusStack' | 'burstDenoise' | 'longExposure' | 'astro';

export interface PanoramaSettings {
  autoCrop: boolean;
  boundaryWarp: number;
  exposureCompensation: boolean;
  projection: PanoramaProjectionMode;
}

export interface HdrSettings {
  autoCrop: boolean;
}

type FocusStackMethod = 'detail' | 'smooth';

export interface FocusStackSettings {
  autoCrop: boolean;
  method: FocusStackMethod;
}

export const MAX_BURST_FRAMES = 64;

type BurstDenoiseSettings = Record<string, never>;

export interface LongExposureSettings {
  autoCrop: boolean;
  smoothMotion: boolean;
}

export interface AstroSettings {
  lightPollution: number;
  trails: boolean;
}

export interface MergeSettingsByKind {
  panorama: PanoramaSettings;
  hdr: HdrSettings;
  focusStack: FocusStackSettings;
  burstDenoise: BurstDenoiseSettings;
  longExposure: LongExposureSettings;
  astro: AstroSettings;
}

export type MergeSettings = MergeSettingsByKind[MergeKind];

export const DEFAULT_MERGE_SETTINGS: MergeSettingsByKind = {
  panorama: {
    autoCrop: true,
    boundaryWarp: 0,
    exposureCompensation: true,
    projection: 'auto',
  },
  hdr: {
    autoCrop: true,
  },
  focusStack: {
    autoCrop: true,
    method: 'detail',
  },
  burstDenoise: {},
  longExposure: {
    autoCrop: true,
    smoothMotion: true,
  },
  astro: {
    lightPollution: 0,
    trails: false,
  },
};

export interface MergePreview {
  base64: string;
  excludedCount: number;
  height: number;
  imageCount: number;
  overlayBase64: string | null;
  projection: PanoramaProjection | null;
  unalignedCount: number;
  width: number;
}

export type CullingSensitivity = 'low' | 'medium' | 'high';

export interface CullingSettings {
  groupSimilar: boolean;
  similarity: CullingSensitivity;
  filterBlurry: boolean;
  blur: CullingSensitivity;
  detectClosedEyes: boolean;
}

export interface CullingProgress {
  current: number;
  total: number;
  stage: 'preparing' | 'analyzing' | 'grouping';
}

export interface ImageAnalysisResult {
  path: string;
  qualityScore: number;
  sharpness: number;
  exposure: number;
  eyesClosed: boolean;
}

export interface CullingSuggestions {
  similarGroups: ImageAnalysisResult[][];
  blurryImages: ImageAnalysisResult[];
  closedEyes: ImageAnalysisResult[];
  ratings: Record<string, number>;
  failedPaths: string[];
}

export type AlbumItem = Album | AlbumGroup;

export type AlbumKind = 'manual' | 'smart' | 'quick';

export interface Album {
  type: 'album';
  id: string;
  name: string;
  icon?: string;
  images: string[];
  kind?: AlbumKind;
  rule?: string;
  count?: number;
}

export interface AlbumGroup {
  type: 'group';
  id: string;
  name: string;
  icon?: string;
  children: AlbumItem[];
  count?: number;
}

export interface FolderNode {
  children: FolderNode[];
  isDir: boolean;
  name: string;
  path: string;
  imageCount?: number;
  hasSubdirs?: boolean;
  modified?: number;
  created?: number;
}

export interface ColumnWidths {
  thumbnail: number;
  name: number;
  date: number;
  rating: number;
  color: number;
  shutter: number;
  aperture: number;
  iso: number;
  focal: number;
}
