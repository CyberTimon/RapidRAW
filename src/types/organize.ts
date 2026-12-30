export interface KeywordFlags {
  includeOnExport: boolean;
  exportParents: boolean;
  exportSynonyms: boolean;
  private: boolean;
  container: boolean;
  person: boolean;
}

export interface KeywordNode {
  id: string;
  name: string;
  path: Array<string>;
  synonyms: Array<string>;
  flags: KeywordFlags;
  count: number;
  children: Array<KeywordNode>;
}

export interface KeywordSuggestion {
  path: Array<string>;
  count: number;
  total: number;
  fromTree: boolean;
  paths?: Array<string>;
}

export interface KeywordSet {
  name: string;
  keywords: Array<Array<string>>;
}

export interface IptcLocation {
  sublocation?: string;
  city?: string;
  state?: string;
  country?: string;
  countryCode?: string;
}

export interface IptcFields {
  title?: string;
  caption?: string;
  creator?: string;
  copyright?: string;
  location?: IptcLocation;
}

export interface LibraryRootInfo {
  id: string;
  name: string;
  path: string;
  state: 'online' | 'offline';
  photoCount: number;
  scanning: boolean;
}

export interface LibraryScope {
  folder?: string;
  recursive?: boolean;
  paths?: Array<string>;
  library?: boolean;
  query?: string;
}

export interface CompletionItem {
  value: string;
  detail: string;
}

export type CatalogApp = 'lightroom' | 'darktable' | 'digikam' | 'captureone';

export interface CatalogPreview {
  counts?: Record<string, number>;
  importedBefore?: boolean;
  linked?: boolean;
  warnings?: Array<string> | number;
  [key: string]: unknown;
}

export interface LibraryJobEvent {
  id: string;
  kind: string;
  label: string;
  state: 'started' | 'progress' | 'finished' | 'failed' | 'cancelled';
  current: number;
  total: number;
  detail?: string;
}

export interface LibraryChangedEvent {
  what: 'albums' | 'keywords' | 'roots' | 'counts';
}

type DuplicateReason = 'fingerprint' | 'capture';

export interface DuplicateGroup {
  reason: DuplicateReason;
  paths: Array<string>;
}

export type ReviewKind = 'duplicates' | 'culling';

export type PhotoGroupReason = DuplicateReason | 'similar' | 'blurry' | 'closedEyes';

export interface PhotoGroup {
  reason: PhotoGroupReason;
  paths: Array<string>;
  best?: string;
  scores?: Record<string, number>;
}

export interface LightroomBridgeCatalog {
  path: string;
  name: string;
  folder: string;
  pending: number;
  waitingPhotos: number;
  waitingAlbums: number;
  applying: boolean;
  missing: number;
  failed: number;
  lastSent: number | null;
  lastAck: number | null;
  syncedAt: number | null;
  pluginInstalled: boolean;
}

export interface LightroomBridgeStatus {
  catalogs: Array<LightroomBridgeCatalog>;
  pluginInstalled: boolean;
}
