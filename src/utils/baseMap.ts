import L from 'leaflet';
import 'leaflet/dist/leaflet.css';

const TILE_URL = 'https://tile.openstreetmap.org/{z}/{x}/{y}.png';
const ATTRIBUTION = '&copy; <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a> contributors';

export const isDarkBackground = () => {
  const value = getComputedStyle(document.documentElement).getPropertyValue('--app-bg-primary');
  const [r, g, b] = value.match(/\d+/g)?.map(Number) ?? [0, 0, 0];
  return r * 0.299 + g * 0.587 + b * 0.114 < 128;
};

export const createBaseMap = (element: HTMLElement) => {
  const map = L.map(element, { zoomControl: false, worldCopyJump: true }).setView([20, 0], 2);
  L.control.zoom({ position: 'bottomright' }).addTo(map);
  L.tileLayer(TILE_URL, { maxZoom: 19, attribution: ATTRIBUTION })
    .on('tileerror', (event) => console.warn('Map tile failed to load:', event.coords, String(event.error)))
    .addTo(map);
  return map;
};

export const searchPinStyle: L.CircleMarkerOptions = {
  radius: 7,
  weight: 3,
  color: '#ffffff',
  fillColor: '#3b82f6',
  fillOpacity: 1,
  interactive: false,
};
