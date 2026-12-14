import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../types/invokes';
import { ExifSortValues } from '../types/library';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';

const generated = new Set<string>();
const pending = new Set<string>();
const exifRequested = new Set<string>();
const sortExifRequested = new Set<string>();
const retried = new Set<string>();
let requestGeneration = 0;
let flushFrame: number | null = null;

const EXIF_CHUNK_SIZE = 2000;

export const readSortValues = async (paths: string[]) => {
  const chunks: string[][] = [];
  for (let i = 0; i < paths.length; i += EXIF_CHUNK_SIZE) chunks.push(paths.slice(i, i + EXIF_CHUNK_SIZE));
  const values: Record<string, ExifSortValues> = {};
  await Promise.all(
    chunks.map((chunk) =>
      invoke<ExifSortValues[]>(Invokes.ReadSortValues, { paths: chunk })
        .then((result) => chunk.forEach((path, i) => (values[path] = result[i])))
        .catch((err) => console.error('Failed to read sort values:', err)),
    ),
  );
  return values;
};

export const loadSortValues = async (paths: string[]) => {
  const { exifSortValues } = useLibraryStore.getState();
  const missing = paths.filter((path) => !exifSortValues[path] && !sortExifRequested.has(path));
  if (missing.length === 0) return;
  missing.forEach((path) => sortExifRequested.add(path));
  const generation = requestGeneration;
  const values = await readSortValues(missing);
  if (generation !== requestGeneration) return;
  useLibraryStore.getState().setLibrary((state) => ({ exifSortValues: { ...state.exifSortValues, ...values } }));
};

export const loadExif = async (paths: string[]) => {
  const { exifByPath } = useLibraryStore.getState();
  const missing = paths.filter((path) => !exifByPath[path] && !exifRequested.has(path));
  missing.forEach((path) => exifRequested.add(path));
  const generation = requestGeneration;
  for (let i = 0; i < missing.length; i += EXIF_CHUNK_SIZE) {
    try {
      const exif = await invoke<Record<string, Record<string, string>>>(Invokes.ReadExifForPaths, {
        paths: missing.slice(i, i + EXIF_CHUNK_SIZE),
      });
      if (generation !== requestGeneration) return;
      if (Object.keys(exif).length > 0) {
        useLibraryStore.getState().setLibrary((state) => ({ exifByPath: { ...state.exifByPath, ...exif } }));
      }
    } catch (err) {
      console.error('Failed to read EXIF:', err);
    }
  }
};

const flushRequests = () => {
  flushFrame = null;
  const paths = Array.from(pending);
  pending.clear();
  if (paths.length === 0) return;
  invoke('update_thumbnail_queue', { paths }).catch((err) => {
    console.error('Failed to update thumbnail queue:', err);
  });
  void loadExif(paths);
};

export const requestThumbnails = (paths: string[]) => {
  let added = false;
  for (const path of paths) {
    if (!generated.has(path) && !pending.has(path)) {
      pending.add(path);
      added = true;
    }
  }
  if (added && flushFrame === null) flushFrame = requestAnimationFrame(flushRequests);
};

export const markGenerated = (path: string) => {
  generated.add(path);
};

export const retryThumbnail = (path: string) => {
  if (retried.has(path)) return;
  retried.add(path);
  generated.delete(path);
  useProcessStore.getState().setProcess((state) => {
    const thumbnails = { ...state.thumbnails };
    const mediumThumbnails = { ...state.mediumThumbnails };
    delete thumbnails[path];
    delete mediumThumbnails[path];
    return { thumbnails, mediumThumbnails };
  });
  requestThumbnails([path]);
};

export const clearThumbnailQueue = () => {
  requestGeneration++;
  generated.clear();
  pending.clear();
  exifRequested.clear();
  sortExifRequested.clear();
  retried.clear();
  if (flushFrame !== null) cancelAnimationFrame(flushFrame);
  flushFrame = null;
  invoke('update_thumbnail_queue', { paths: [] }).catch(console.error);
};

export const forgetThumbnails = () => {
  clearThumbnailQueue();
  useProcessStore.getState().setProcess({ thumbnails: {}, mediumThumbnails: {} });
};
