import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import { platform } from '@tauri-apps/plugin-os';

const TILE_URL = 'https://tile.openstreetmap.org/{z}/{x}/{y}.png';
const ATTRIBUTION = '&copy; <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a> contributors';
const APPLE_TILE_URL = 'applemap://localhost/{z}/{x}/{y}';
const APPLE_ATTRIBUTION = '<a href="https://www.apple.com/legal/internet-services/maps/">Apple Maps</a>';
const APPLE_MIN_ZOOM = 1;
const APPLE_MAX_ZOOM = 20;

export const isDarkBackground = () => {
  const value = getComputedStyle(document.documentElement).getPropertyValue('--app-bg-primary');
  const [r, g, b] = value.match(/\d+/g)?.map(Number) ?? [0, 0, 0];
  return r * 0.299 + g * 0.587 + b * 0.114 < 128;
};

const usesAppleMaps = (() => {
  try {
    return platform() === 'macos';
  } catch {
    return false;
  }
})();

export const invertsDarkTiles = !usesAppleMaps;

export const createBaseMap = (element: HTMLElement) => {
  const map = L.map(element, {
    zoomControl: false,
    worldCopyJump: true,
    minZoom: usesAppleMaps ? APPLE_MIN_ZOOM : 0,
  }).setView([20, 0], 2);
  L.control.zoom({ position: 'bottomright' }).addTo(map);
  const tiles = usesAppleMaps
    ? L.tileLayer(`${APPLE_TILE_URL}${isDarkBackground() ? '-dark' : ''}`, {
        minZoom: APPLE_MIN_ZOOM,
        maxZoom: APPLE_MAX_ZOOM,
        attribution: APPLE_ATTRIBUTION,
      })
    : L.tileLayer(TILE_URL, { maxZoom: 19, attribution: ATTRIBUTION });
  tiles
    .on('tileerror', (event) => console.warn('Map tile failed to load:', event.coords, String(event.error)))
    .addTo(map);
  return map;
};

export const visibleArea = (map: L.Map | null) => {
  if (!map) return null;
  const bounds = map.getBounds();
  const center = bounds.getCenter().wrap();
  return {
    lat: center.lat,
    lon: center.lng,
    latSpan: Math.min(bounds.getNorth() - bounds.getSouth(), 180),
    lonSpan: Math.min(bounds.getEast() - bounds.getWest(), 360),
  };
};

export const searchPinStyle: L.CircleMarkerOptions = {
  radius: 7,
  weight: 3,
  color: '#ffffff',
  fillColor: '#3b82f6',
  fillOpacity: 1,
  interactive: false,
};
