import L from '../../../../utils/leaflet-setup';
import 'leaflet.markercluster';
import { ImageFile } from '../../../../types/library';
import { useProcessStore } from '../../../../store/useProcessStore';

interface DistanceGridPoint {
  x?: number;
  y?: number;
}

interface DistanceGridPrototype {
  __rapidraw_patched?: boolean;
  _grid: Record<string, Record<string, unknown[] | undefined> | undefined>;
  _sqDist(p: DistanceGridPoint | null | undefined, p2: DistanceGridPoint | null | undefined): number;
  removeObject(obj: unknown, point: DistanceGridPoint | null | undefined): boolean;
}

interface LeafletWithDistanceGrid {
  DistanceGrid?: {
    prototype: DistanceGridPrototype;
  };
}

const distanceGrid = (L as unknown as LeafletWithDistanceGrid).DistanceGrid;
if (distanceGrid && distanceGrid.prototype) {
  const dgProto = distanceGrid.prototype;
  if (!dgProto.__rapidraw_patched) {
    dgProto.__rapidraw_patched = true;

    const origSqDist = dgProto._sqDist;
    dgProto._sqDist = function (p: DistanceGridPoint | null | undefined, p2: DistanceGridPoint | null | undefined) {
      if (!p || !p2 || typeof p.x !== 'number' || typeof p2.x !== 'number') {
        return Infinity;
      }
      return origSqDist.call(this, p, p2);
    };

    const origRemoveObject = dgProto.removeObject;
    dgProto.removeObject = function (obj: unknown, point: DistanceGridPoint | null | undefined) {
      const found = origRemoveObject.call(this, obj, point);
      if (!found) {
        const grid = this._grid;
        for (const r in grid) {
          const row = grid[r];
          if (!row) continue;
          for (const c in row) {
            const cell = row[c];
            if (!cell) continue;
            const idx = cell.indexOf(obj);
            if (idx !== -1) {
              cell.splice(idx, 1);
              if (cell.length === 0) {
                delete row[c];
              }
              return true;
            }
          }
        }
      }
      return found;
    };
  }
}

export type MapStyle = 'dark' | 'osm' | 'satellite';

export interface MapLayerConfig {
  id: MapStyle;
  label: string;
  icon: string;
  url: string;
  attribution: string;
  className?: string;
  maxZoom: number;
}

export const MAP_LAYERS: Record<MapStyle, MapLayerConfig> = {
  dark: {
    id: 'dark',
    label: 'Dark OSM',
    icon: '🌙',
    url: 'https://tile.openstreetmap.org/{z}/{x}/{y}.png',
    attribution: '&copy; <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a> contributors',
    className: 'dark-map-tiles',
    maxZoom: 19,
  },
  osm: {
    id: 'osm',
    label: 'OpenStreetMap',
    icon: '☀️',
    url: 'https://tile.openstreetmap.org/{z}/{x}/{y}.png',
    attribution: '&copy; <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a> contributors',
    className: '',
    maxZoom: 19,
  },
  satellite: {
    id: 'satellite',
    label: 'Satellite',
    icon: '🛰️',
    url: 'https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}',
    attribution:
      'Tiles &copy; Esri &mdash; Source: Esri, i-cubed, USDA, USGS, AEX, GeoEye, Getmapping, Aerogrid, IGN, IGP, UPR-EGP, and GIS User Community',
    className: '',
    maxZoom: 19,
  },
};

export interface MapPhotoItem {
  id: string;
  path: string;
  filename: string;
  lat: number;
  lon: number;
  timestamp: string | null;
  isRaw: boolean;
  image: ImageFile;
  hasNativeGps: boolean;
  isGpsModified: boolean;
}

export function toDmsString(val: number): string {
  const absVal = Math.abs(val);
  const deg = Math.floor(absVal);
  const minFull = (absVal - deg) * 60;
  const min = Math.floor(minFull);
  const sec = (minFull - min) * 60;
  return `${deg} deg ${min} min ${sec.toFixed(4)} sec`;
}

export function getBestThumbnail(path: string): string | undefined {
  const proc = useProcessStore.getState();
  return proc.mediumThumbnails[path] || proc.thumbnails[path] || undefined;
}

export function createCustomPin(isSelected: boolean, isRaw: boolean, photoPath?: string): L.DivIcon {
  const primaryColor = isSelected ? '#38bdf8' : isRaw ? '#f59e0b' : '#0284c7';
  const glow = isSelected ? 'filter: drop-shadow(0 0 10px rgba(56, 189, 248, 0.9));' : '';
  const encPath = photoPath ? encodeURIComponent(photoPath) : '';

  const html = `
    <div data-map-pin="photo" data-photo-path="${encPath}" style="${glow} width: 28px; height: 36px; display: inline-block; cursor: grab;">
      <svg width="28" height="36" viewBox="0 0 28 36" fill="none" xmlns="http://www.w3.org/2000/svg" style="pointer-events: none;">
        <path d="M14 0C6.268 0 0 6.268 0 14C0 24.5 14 36 14 36C14 36 28 24.5 28 14C28 6.268 21.732 0 14 0Z" fill="${primaryColor}"/>
        <circle cx="14" cy="14" r="11" fill="#0f172a"/>
        <circle cx="14" cy="14" r="5" fill="${primaryColor}"/>
      </svg>
    </div>
  `;

  return L.divIcon({
    html,
    className: 'custom-photo-pin',
    iconSize: [28, 36],
    iconAnchor: [14, 36],
  });
}

export function createThumbnailLoadingPin(
  isSelected: boolean,
  isRaw: boolean,
  _filename: string,
  photoPath?: string,
): L.DivIcon {
  const borderColor = isSelected ? '#38bdf8' : isRaw ? '#f59e0b' : '#0284c7';
  const glow = isSelected
    ? 'box-shadow: 0 0 16px rgba(56, 189, 248, 0.9), 0 4px 10px rgba(0, 0, 0, 0.6);'
    : 'box-shadow: 0 4px 10px rgba(0, 0, 0, 0.6);';
  const encPath = photoPath ? encodeURIComponent(photoPath) : '';

  const html = `
    <div data-map-pin="photo" data-photo-path="${encPath}" style="position: relative; cursor: grab; display: flex; flex-direction: column; align-items: center; ${isSelected ? 'z-index: 100000 !important;' : ''}">
      <div data-front-card="true" style="
        width: 96px;
        height: 96px;
        border-radius: 12px;
        border: ${isSelected ? '3px' : '2px'} solid ${borderColor};
        overflow: hidden;
        background-color: #0f172a;
        ${glow}
        display: flex;
        align-items: center;
        justify-content: center;
        position: relative;
        cursor: grab;
      ">
        <svg width="36" height="36" viewBox="0 0 24 24" fill="none" stroke="${borderColor}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" style="opacity: 0.6; pointer-events: none;">
          <rect width="18" height="18" x="3" y="3" rx="2" ry="2"/>
          <circle cx="9" cy="9" r="2"/>
          <path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21"/>
        </svg>
      </div>
      <div style="
        width: 0;
        height: 0;
        border-left: 9px solid transparent;
        border-right: 9px solid transparent;
        border-top: 10px solid ${borderColor};
        margin-top: -1px;
        pointer-events: none;
      "></div>
    </div>
  `;

  return L.divIcon({
    html,
    className: 'photo-thumbnail-pin-loading',
    iconSize: [96, 106],
    iconAnchor: [48, 106],
  });
}

export function createPhotoThumbnailPin(
  thumbnailUrl: string,
  isSelected: boolean,
  isRaw: boolean,
  filename: string,
  photoPath?: string,
): L.DivIcon {
  const borderColor = isSelected ? '#38bdf8' : isRaw ? '#f59e0b' : '#0284c7';
  const glow = isSelected
    ? 'box-shadow: 0 0 16px rgba(56, 189, 248, 0.9), 0 4px 10px rgba(0, 0, 0, 0.6);'
    : 'box-shadow: 0 4px 10px rgba(0, 0, 0, 0.6);';
  const encPath = photoPath ? encodeURIComponent(photoPath) : '';

  const html = `
    <div data-map-pin="photo" data-photo-path="${encPath}" style="position: relative; cursor: grab; display: flex; flex-direction: column; align-items: center; ${isSelected ? 'z-index: 100000 !important;' : ''}">
      <div data-front-card="true" style="
        width: 96px;
        height: 96px;
        border-radius: 12px;
        border: ${isSelected ? '3px' : '2px'} solid ${borderColor};
        overflow: hidden;
        background-color: #0b0f19;
        ${glow}
        display: flex;
        align-items: center;
        justify-content: center;
        position: relative;
        cursor: grab;
      ">
        <img
          src="${thumbnailUrl}"
          alt="${filename}"
          draggable="false"
          style="width: 100%; height: 100%; object-fit: cover; display: block; pointer-events: none; -webkit-user-drag: none; user-select: none;"
          loading="eager"
        />
      </div>
      <div style="
        width: 0;
        height: 0;
        border-left: 9px solid transparent;
        border-right: 9px solid transparent;
        border-top: 10px solid ${borderColor};
        margin-top: -1px;
        pointer-events: none;
      "></div>
    </div>
  `;

  return L.divIcon({
    html,
    className: 'photo-thumbnail-pin',
    iconSize: [96, 106],
    iconAnchor: [48, 106],
  });
}

export function createClusterThumbnailPin(
  thumbnailUrl: string,
  count: number,
  clusterId?: number,
  activeIndex?: number,
  isSelected: boolean = false,
): L.DivIcon {
  const countLabel =
    activeIndex !== undefined ? `${activeIndex + 1}/${count}` : count > 999 ? '999+' : count.toString();

  const borderColor = isSelected ? '#38bdf8' : '#0284c7';
  const glow = isSelected
    ? 'box-shadow: 0 0 18px rgba(56, 189, 248, 0.9), 0 8px 16px rgba(0, 0, 0, 0.7);'
    : 'box-shadow: 0 4px 12px rgba(0, 0, 0, 0.6);';

  const html = `
    <div data-map-pin="cluster" data-cluster-id="${clusterId ?? ''}" style="position: relative; cursor: grab; display: flex; flex-direction: column; align-items: center; ${isSelected ? 'z-index: 100000 !important;' : ''}">
      <div data-stack-card="2" style="
        position: absolute;
        width: 90px;
        height: 90px;
        top: -4px;
        left: 5px;
        border-radius: 12px;
        background: #0f172a;
        border: 2px solid rgba(56, 189, 248, 0.35);
        transform: rotate(4deg);
        box-shadow: 0 4px 10px rgba(0, 0, 0, 0.5);
        cursor: pointer;
      "></div>
      <div data-stack-card="1" style="
        position: absolute;
        width: 93px;
        height: 93px;
        top: -2px;
        left: 1px;
        border-radius: 12px;
        background: #1e293b;
        border: 2px solid rgba(56, 189, 248, 0.6);
        transform: rotate(-3deg);
        box-shadow: 0 4px 12px rgba(0, 0, 0, 0.6);
        cursor: pointer;
      "></div>
      <div data-front-card="true" style="
        position: relative;
        width: 96px;
        height: 96px;
        border-radius: 12px;
        border: ${isSelected ? '3px' : '2px'} solid ${borderColor};
        overflow: hidden;
        background-color: #0b0f19;
        ${glow}
        display: flex;
        align-items: center;
        justify-content: center;
        cursor: grab;
      ">
        <img
          src="${thumbnailUrl}"
          alt="Cluster"
          draggable="false"
          style="width: 100%; height: 100%; object-fit: cover; display: block; pointer-events: none; -webkit-user-drag: none; user-select: none;"
          loading="eager"
        />
        <div style="
          position: absolute;
          top: 4px;
          right: 4px;
          background: #0284c7;
          color: #ffffff;
          font-size: 11px;
          font-weight: 800;
          font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
          padding: 2px 6px;
          border-radius: 9999px;
          border: 1.5px solid #38bdf8;
          box-shadow: 0 2px 8px rgba(0, 0, 0, 0.75);
          display: flex;
          align-items: center;
          gap: 3px;
          z-index: 10;
          pointer-events: none;
          user-select: none;
        ">
          <svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" style="opacity: 0.9; pointer-events: none;">
            <polygon points="12 2 2 7 12 12 22 7 12 2"/>
            <polyline points="2 17 12 22 22 17"/>
            <polyline points="2 12 12 17 22 12"/>
          </svg>
          <span data-cluster-badge>${countLabel}</span>
        </div>
      </div>
      <div style="
        width: 0;
        height: 0;
        border-left: 9px solid transparent;
        border-right: 9px solid transparent;
        border-top: 10px solid ${borderColor};
        margin-top: -1px;
        pointer-events: none;
      "></div>
    </div>
  `;

  return L.divIcon({
    html,
    className: 'photo-cluster-thumbnail-pin',
    iconSize: [96, 106],
    iconAnchor: [48, 106],
  });
}

export function createClusterLoadingPin(
  count: number,
  clusterId?: number,
  activeIndex?: number,
  isSelected: boolean = false,
): L.DivIcon {
  const countLabel =
    activeIndex !== undefined ? `${activeIndex + 1}/${count}` : count > 999 ? '999+' : count.toString();

  const borderColor = isSelected ? '#38bdf8' : '#0284c7';
  const glow = isSelected
    ? 'box-shadow: 0 0 18px rgba(56, 189, 248, 0.9), 0 8px 16px rgba(0, 0, 0, 0.7);'
    : 'box-shadow: 0 4px 12px rgba(0, 0, 0, 0.6);';
  const scale = isSelected ? 'scale(1.1)' : 'scale(1)';

  const html = `
    <div data-map-pin="cluster" data-cluster-id="${clusterId ?? ''}" style="position: relative; cursor: grab; display: flex; flex-direction: column; align-items: center; transition: transform 0.2s cubic-bezier(0.34, 1.56, 0.64, 1); transform-origin: 50% 100%; transform: ${scale};">
      <div data-stack-card="2" style="
        position: absolute;
        width: 90px;
        height: 90px;
        top: -4px;
        left: 5px;
        border-radius: 12px;
        background: #0f172a;
        border: 2px solid rgba(56, 189, 248, 0.35);
        transform: rotate(4deg);
        box-shadow: 0 4px 10px rgba(0, 0, 0, 0.5);
        cursor: pointer;
      "></div>
      <div data-stack-card="1" style="
        position: absolute;
        width: 93px;
        height: 93px;
        top: -2px;
        left: 1px;
        border-radius: 12px;
        background: #1e293b;
        border: 2px solid rgba(56, 189, 248, 0.6);
        transform: rotate(-3deg);
        box-shadow: 0 4px 12px rgba(0, 0, 0, 0.6);
        cursor: pointer;
      "></div>
      <div data-front-card="true" style="
        position: relative;
        width: 96px;
        height: 96px;
        border-radius: 12px;
        border: ${isSelected ? '3px' : '2px'} solid ${borderColor};
        overflow: hidden;
        background-color: #0f172a;
        ${glow}
        display: flex;
        align-items: center;
        justify-content: center;
        cursor: grab;
      ">
        <svg width="34" height="34" viewBox="0 0 24 24" fill="none" stroke="${borderColor}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" style="opacity: 0.6; pointer-events: none;">
          <polygon points="12 2 2 7 12 12 22 7 12 2"/>
          <polyline points="2 17 12 22 22 17"/>
          <polyline points="2 12 12 17 22 12"/>
        </svg>
        <div style="
          position: absolute;
          top: 4px;
          right: 4px;
          background: #0284c7;
          color: #ffffff;
          font-size: 11px;
          font-weight: 800;
          font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
          padding: 2px 6px;
          border-radius: 9999px;
          border: 1.5px solid #38bdf8;
          box-shadow: 0 2px 8px rgba(0, 0, 0, 0.75);
          display: flex;
          align-items: center;
          gap: 3px;
          z-index: 10;
          pointer-events: none;
          user-select: none;
        ">
          <svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" style="opacity: 0.9; pointer-events: none;">
            <polygon points="12 2 2 7 12 12 22 7 12 2"/>
            <polyline points="2 17 12 22 22 17"/>
            <polyline points="2 12 12 17 22 12"/>
          </svg>
          <span data-cluster-badge>${countLabel}</span>
        </div>
      </div>
      <div style="
        width: 0;
        height: 0;
        border-left: 9px solid transparent;
        border-right: 9px solid transparent;
        border-top: 10px solid ${borderColor};
        margin-top: -1px;
        pointer-events: none;
      "></div>
    </div>
  `;

  return L.divIcon({
    html,
    className: 'photo-cluster-thumbnail-pin-loading',
    iconSize: [96, 106],
    iconAnchor: [48, 106],
  });
}

export function createCompactClusterPin(count: number, clusterId?: number): L.DivIcon {
  const countLabel = count > 999 ? '999+' : count.toString();
  const c = count < 10 ? 'small' : count < 100 ? 'medium' : 'large';
  return L.divIcon({
    html: `<div data-map-pin="cluster" data-cluster-id="${clusterId ?? ''}"><span>${countLabel}</span></div>`,
    className: `marker-cluster marker-cluster-${c}`,
    iconSize: new L.Point(40, 40),
  });
}

export function createPhotoDragAvatar(
  photoPath: string,
  count: number,
  isThumbnailMode: boolean,
  left: number,
  top: number,
): HTMLDivElement {
  const pinWidth = isThumbnailMode ? 96 : 28;
  const pinHeight = isThumbnailMode ? 106 : 36;

  const avatarEl = document.createElement('div');
  avatarEl.className = 'photo-drag-avatar';
  avatarEl.style.cssText = `
    position: fixed;
    left: ${left}px;
    top: ${top}px;
    width: ${pinWidth}px;
    height: ${pinHeight}px;
    pointer-events: none;
    z-index: 9999999;
    filter: drop-shadow(0 12px 24px rgba(0, 0, 0, 0.7));
  `;

  const activeThumb = getBestThumbnail(photoPath);
  const countBadge =
    count > 1
      ? `
    <div style="
      position: absolute;
      top: 4px;
      right: 4px;
      background: #0284c7;
      color: #ffffff;
      font-size: 11px;
      font-weight: 800;
      font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
      padding: 2px 6px;
      border-radius: 9999px;
      border: 1.5px solid #38bdf8;
      box-shadow: 0 2px 8px rgba(0, 0, 0, 0.75);
      display: flex;
      align-items: center;
      gap: 3px;
      z-index: 10;
      pointer-events: none;
      user-select: none;
    ">
      <svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
        <polygon points="12 2 2 7 12 12 22 7 12 2"/>
        <polyline points="2 17 12 22 22 17"/>
        <polyline points="2 12 12 17 22 12"/>
      </svg>
      <span>${count}</span>
    </div>
    `
      : '';

  if (isThumbnailMode) {
    avatarEl.innerHTML = `
      <div style="
        width: 96px;
        height: 96px;
        border-radius: 12px;
        border: 3px solid #38bdf8;
        overflow: hidden;
        background-color: #0b0f19;
        box-shadow: 0 0 20px rgba(56, 189, 248, 0.7);
        display: flex;
        align-items: center;
        justify-content: center;
        position: relative;
      ">
        ${
          activeThumb
            ? `<img src="${activeThumb}" style="width: 100%; height: 100%; object-fit: cover; display: block;" draggable="false" />`
            : `<div style="color: #38bdf8; font-size: 11px; font-weight: 600;">${
                count > 1 ? `Moving ${count}...` : 'Moving...'
              }</div>`
        }
        ${countBadge}
      </div>
      <div style="
        width: 0;
        height: 0;
        border-left: 9px solid transparent;
        border-right: 9px solid transparent;
        border-top: 10px solid #38bdf8;
        margin-left: auto;
        margin-right: auto;
        margin-top: -1px;
      "></div>
    `;
  } else {
    avatarEl.innerHTML = `
      <div style="position: relative; filter: drop-shadow(0 0 10px rgba(56, 189, 248, 0.9)); width: 28px; height: 36px; display: inline-block;">
        <svg width="28" height="36" viewBox="0 0 28 36" fill="none" xmlns="http://www.w3.org/2000/svg">
          <path d="M14 0C6.268 0 0 6.268 0 14C0 24.5 14 36 14 36C14 36 28 24.5 28 14C28 6.268 21.732 0 14 0Z" fill="#38bdf8"/>
          <circle cx="14" cy="14" r="11" fill="#0f172a"/>
          <circle cx="14" cy="14" r="5" fill="#38bdf8"/>
        </svg>
        ${countBadge}
      </div>
    `;
  }

  return avatarEl;
}
