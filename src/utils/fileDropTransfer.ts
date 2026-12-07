import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../types/invokes';

const RECENT_TEMPLATES_KEY = 'fileDropTransfer.recentTemplates';
const CONFLICT_ACTION_KEY = 'fileDropTransfer.conflictAction';
const MAX_RECENT_TEMPLATES = 8;

export type FileDropTransferMode = 'move' | 'copy';
export type FileTransferConflictAction = 'replace' | 'ignore';

export interface FileDropTransferGroup {
  subdirectory: string;
  paths: string[];
  conflictPaths: string[];
}

export class InvalidFileDropTransferPathError extends Error {}

export const readRecentFileDropTemplates = (): string[] => {
  const stored = localStorage.getItem(RECENT_TEMPLATES_KEY);
  if (!stored) return [];
  const parsed: unknown = JSON.parse(stored);
  return Array.isArray(parsed) && parsed.every((value) => typeof value === 'string') ? parsed : [];
};

export const rememberFileDropTemplate = (template: string): void => {
  const normalized = template.trim();
  const recent = readRecentFileDropTemplates().filter((item) => item !== normalized);
  localStorage.setItem(RECENT_TEMPLATES_KEY, JSON.stringify([normalized, ...recent].slice(0, MAX_RECENT_TEMPLATES)));
};

export const readFileDropConflictAction = (): FileTransferConflictAction =>
  localStorage.getItem(CONFLICT_ACTION_KEY) === 'replace' ? 'replace' : 'ignore';

export const rememberFileDropConflictAction = (action: FileTransferConflictAction): void => {
  localStorage.setItem(CONFLICT_ACTION_KEY, action);
};

const getSafeSubdirectory = (value: string): string | null => {
  const normalized = value.replace(/\\/g, '/');
  if (!normalized || normalized.startsWith('/') || /^[a-zA-Z]:/.test(normalized)) return null;

  const segments = normalized.split('/');
  if (segments.some((segment) => !segment || segment === '.' || segment === '..' || segment.includes(':'))) {
    return null;
  }
  return segments.join('/');
};

const getDestinationPath = (destinationFolder: string, subdirectory: string): string => {
  const separator = destinationFolder.includes('\\') ? '\\' : '/';
  const normalizedDestination = destinationFolder.replace(/[\\/]+$/, '');
  const isDriveRoot = /^[a-zA-Z]:$/.test(normalizedDestination) && destinationFolder.endsWith(separator);
  const prefix = isDriveRoot
    ? `${normalizedDestination}${separator}`
    : `${normalizedDestination || separator}${normalizedDestination ? separator : ''}`;
  return `${prefix}${subdirectory.replace(/\//g, separator)}`;
};

export const getUniqueFileDropPaths = (sourcePaths: string[]): string[] => {
  const seenPaths = new Set<string>();
  return sourcePaths.filter((path) => {
    const sourcePath = path.split('?vc=')[0];
    if (seenPaths.has(sourcePath)) return false;
    seenPaths.add(sourcePath);
    return true;
  });
};

export const resolveFileDropTransferGroups = async (
  sourcePaths: string[],
  template: string,
): Promise<FileDropTransferGroup[]> => {
  const uniqueSourcePaths = getUniqueFileDropPaths(sourcePaths);

  const resolvedPaths = await Promise.all(
    uniqueSourcePaths.map(async (path, index) => {
      const sequence = String(index + 1).padStart(String(uniqueSourcePaths.length).length, '0');
      const resolved = await invoke<string>(Invokes.ResolveExportFileStem, {
        path: path.split('?vc=')[0],
        filenameTemplate: template.replaceAll('{sequence}', sequence),
      });
      const subdirectory = getSafeSubdirectory(resolved);
      if (!subdirectory) throw new InvalidFileDropTransferPathError();
      return { path, subdirectory };
    }),
  );

  const groupedPaths = new Map<string, string[]>();
  resolvedPaths.forEach(({ path, subdirectory }) => {
    const paths = groupedPaths.get(subdirectory) || [];
    paths.push(path);
    groupedPaths.set(subdirectory, paths);
  });

  return Array.from(groupedPaths, ([subdirectory, paths]) => ({
    subdirectory,
    paths,
    conflictPaths: [],
  }));
};

export const resolveFileDropTransferConflicts = async (
  groups: FileDropTransferGroup[],
  destinationFolder: string,
): Promise<FileDropTransferGroup[]> =>
  Promise.all(
    groups.map(async (group) => {
      const conflictPaths = await invoke<string[]>(Invokes.GetFileTransferConflicts, {
        sourcePaths: group.paths,
        destinationFolder: getDestinationPath(destinationFolder, group.subdirectory),
      });
      return { ...group, conflictPaths };
    }),
  );
