import type { Progress } from './library';

export enum FileFormats {
  Jpeg = 'jpeg',
  Png = 'png',
  Tiff = 'tiff',
  Webp = 'webp',
  Jxl = 'jxl',
  Avif = 'avif',
  Cube = 'cube',
}

export const FILE_FORMATS: Array<FileFormat> = [
  { id: FileFormats.Jpeg, name: 'JPEG', extensions: ['jpg', 'jpeg'] },
  { id: FileFormats.Png, name: 'PNG', extensions: ['png'] },
  { id: FileFormats.Tiff, name: 'TIFF', extensions: ['tiff'] },
  { id: FileFormats.Webp, name: 'WebP', extensions: ['webp'] },
  { id: FileFormats.Jxl, name: 'JPEG XL', extensions: ['jxl'] },
  { id: FileFormats.Avif, name: 'AVIF', extensions: ['avif'] },
  { id: FileFormats.Cube, name: 'CUBE LUT', extensions: ['cube'] },
];

export const FILENAME_VARIABLES: Array<string> = [
  '{original_filename}',
  '{original_filename_number}',
  '{sequence}',
  '{sequence:4}',
  '{YYYY}',
  '{MM}',
  '{DD}',
  '{hh}',
  '{mm}',
  '{ss}',
];

const UNIQUE_FILENAME_VARIABLES: Array<string> = ['{original_filename}', '{original_filename_number}', '{sequence}'];
const PADDED_SEQUENCE = /\{sequence:\d{1,2}\}/;

export const DEFAULT_FILENAME_TEMPLATE = '{original_filename}_edited';

export const isUniqueFilenameTemplate = (template: string): boolean =>
  UNIQUE_FILENAME_VARIABLES.some((variable) => template.includes(variable)) || PADDED_SEQUENCE.test(template);

export type TiffBitDepth = 8 | 16;

export enum ExportColorSpace {
  Srgb = 'srgb',
  DisplayP3 = 'displayP3',
  AdobeRgb = 'adobeRgb',
  ProPhotoRgb = 'proPhotoRgb',
  Rec2020 = 'rec2020',
}

export const EXPORT_COLOR_SPACES: Array<{ label: string; value: ExportColorSpace }> = [
  { label: 'sRGB', value: ExportColorSpace.Srgb },
  { label: 'Display P3', value: ExportColorSpace.DisplayP3 },
  { label: 'Adobe RGB', value: ExportColorSpace.AdobeRgb },
  { label: 'ProPhoto RGB', value: ExportColorSpace.ProPhotoRgb },
  { label: 'Rec. 2020', value: ExportColorSpace.Rec2020 },
];

export const COLOR_SPACE_FILE_FORMATS: Array<string> = [
  FileFormats.Jpeg,
  FileFormats.Png,
  FileFormats.Tiff,
  FileFormats.Webp,
  FileFormats.Jxl,
];

export const HDR_FILE_FORMATS: Array<string> = [FileFormats.Jpeg, FileFormats.Jxl];
export const DEFAULT_HDR_HEADROOM = 2;

export const DEFAULT_EXPORT_DPI = 96;
export const MAX_EXPORT_DPI = 65535;

export const LAST_USED_PRESET_ID = '__last_used__';

export enum ConflictAction {
  CreateUnique = 'createUnique',
  Overwrite = 'overwrite',
  OverwriteIfChanged = 'overwriteIfChanged',
  Skip = 'skip',
}

export interface ExportSettings {
  filenameTemplate: string | null;
  jpegQuality: number;
  tiffBitDepth: TiffBitDepth;
  colorSpace: ExportColorSpace;
  hdr: boolean;
  hdrHeadroom: number;
  keepMetadata: boolean;
  preserveTimestamps: boolean;
  resize: {
    mode: string;
    value: number;
    dontEnlarge: boolean;
  } | null;
  border: {
    basis: BorderBasis;
    horizontalPercent: number;
    verticalPercent: number;
    color: string;
  } | null;
  pad: {
    ratioWidth: number;
    ratioHeight: number;
    color: string;
  } | null;
  stripGps: boolean;
  watermark: WatermarkSettings | null;
  exportMasks?: boolean;
  exportOriginal?: {
    crop: boolean;
    keepExposure: boolean;
  } | null;
  preserveFolders?: boolean;
  destinationType?: string;
  subfolder?: string;
  dpi?: number;
  onConflict?: ConflictAction;
}

export enum BorderBasis {
  LongEdge = 'longEdge',
  ShortEdge = 'shortEdge',
  EachEdge = 'eachEdge',
}

export enum WatermarkAnchor {
  TopLeft = 'topLeft',
  TopCenter = 'topCenter',
  TopRight = 'topRight',
  CenterLeft = 'centerLeft',
  Center = 'center',
  CenterRight = 'centerRight',
  BottomLeft = 'bottomLeft',
  BottomCenter = 'bottomCenter',
  BottomRight = 'bottomRight',
}

export enum WatermarkSourceKind {
  Image = 'image',
  Text = 'text',
}

export interface TextWatermark {
  text: string;
  font: string | null;
  weight: number;
  color: string;
}

export type WatermarkSource =
  { kind: WatermarkSourceKind.Image; path: string } | ({ kind: WatermarkSourceKind.Text } & TextWatermark);

export interface WatermarkSettings {
  source: WatermarkSource;
  anchor: WatermarkAnchor;
  scale: number;
  offsetX: number;
  offsetY: number;
  opacity: number;
}

export interface ExportState {
  destination?: string | null;
  isOriginalFolder?: boolean;
  errorMessage: string;
  progress: Progress;
  status: Status;
  exportedCount?: number;
  skippedCount?: number;
}

export interface FileFormat {
  extensions: Array<string>;
  id: string;
  name: string;
}

export interface ImportState {
  destination?: string | null;
  errorMessage: string;
  path?: string;
  progress?: Progress;
  status: Status;
}

export enum Status {
  Cancelled = 'cancelled',
  Cancelling = 'cancelling',
  Exporting = 'exporting',
  Error = 'error',
  Idle = 'idle',
  Importing = 'importing',
  Success = 'success',
}

export interface ExportPreset {
  id: string;
  name: string;
  fileFormat: string;
  jpegQuality: number;
  tiffBitDepth?: TiffBitDepth;
  colorSpace?: ExportColorSpace;
  hdr?: boolean;
  hdrHeadroom?: number;
  dpi?: number;
  enableResize: boolean;
  resizeMode: string;
  resizeValue: number;
  dontEnlarge: boolean;
  enablePad?: boolean;
  padRatioWidth?: number;
  padRatioHeight?: number;
  padColor?: string;
  enableBorder?: boolean;
  borderBasis?: string;
  borderHorizontalPercent?: number;
  borderVerticalPercent?: number;
  borderColor?: string;
  keepMetadata: boolean;
  preserveTimestamps: boolean;
  stripGps: boolean;
  exportMasks?: boolean;
  exportOriginal?: boolean;
  originalCrop?: boolean;
  originalKeepExposure?: boolean;
  preserveFolders?: boolean;
  filenameTemplate: string;
  enableWatermark: boolean;
  watermarkPath: string | null;
  watermarkAnchor: string;
  watermarkScale: number;
  watermarkSpacing: number;
  watermarkOffsetX?: number;
  watermarkOffsetY?: number;
  watermarkOpacity: number;
  watermarkSource?: WatermarkSourceKind;
  watermarkText?: string;
  watermarkFont?: string | null;
  watermarkFontWeight?: number;
  watermarkColor?: string;
  lastExportPath?: string;
  destinationType?: string;
  subfolder?: string;
  openFolderAfterExport?: boolean;
  onConflict?: ConflictAction;
}
