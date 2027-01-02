import { invoke } from '@tauri-apps/api/core';
import { create } from 'zustand';
import { Invokes } from '../types/invokes';

export interface Gps {
  lat: number;
  lon: number;
}

export interface PhotoLocation extends Gps {
  edited: boolean;
}

interface MapState {
  locations: Record<string, PhotoLocation>;
  loading: boolean;
}

export const useMapStore = create<MapState>(() => ({ locations: {}, loading: false }));

let request = 0;

export const loadPhotoLocations = async (paths: string[]) => {
  const id = ++request;
  useMapStore.setState({ loading: true });
  try {
    const locations = await invoke<Record<string, PhotoLocation>>(Invokes.PhotoLocations, { paths });
    if (id === request) useMapStore.setState({ locations });
  } finally {
    if (id === request) useMapStore.setState({ loading: false });
  }
};

export const writePhotoGps = async (changes: Array<{ path: string; gps: Gps | null }>) => {
  const groups = new Map<string, { gps: Gps | null; paths: string[] }>();
  changes.forEach(({ path, gps }) => {
    const key = gps ? `${gps.lat},${gps.lon}` : '';
    const group = groups.get(key) ?? { gps, paths: [] };
    group.paths.push(path);
    groups.set(key, group);
  });
  for (const { gps, paths } of groups.values()) await invoke(Invokes.SetMetaForPaths, { paths, patch: { gps } });
  await loadPhotoLocations(Object.keys(useMapStore.getState().locations).concat(changes.map((c) => c.path)));
};
