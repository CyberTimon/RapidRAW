import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import { invoke } from '@tauri-apps/api/core';
import { Loader2, MapPin, MapPinOff, Search, X } from 'lucide-react';
import clsx from 'clsx';
import Button from '../../ui/Button';
import { ImageFile } from '../../../types/library';
import { useProcessStore } from '../../../store/useProcessStore';
import { loadPhotoLocations, PhotoLocation, useMapStore } from '../../../store/useMapStore';
import { setPhotoLocations } from '../../../utils/libraryOps';
import { Invokes } from '../../../types/invokes';

interface MapViewProps {
  imageList: Array<ImageFile>;
  multiSelectedPaths: Array<string>;
  onImageClick(path: string, event: MouseEvent): void;
  onImageDoubleClick(path: string): void;
  onRequestThumbnails?(paths: string[]): void;
  theme: string;
}

const TILE_URL = 'https://tile.openstreetmap.org/{z}/{x}/{y}.png';
const ATTRIBUTION = '&copy; <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a> contributors';

const isDarkBackground = () => {
  const value = getComputedStyle(document.documentElement).getPropertyValue('--app-bg-primary');
  const [r, g, b] = value.match(/\d+/g)?.map(Number) ?? [0, 0, 0];
  return r * 0.299 + g * 0.587 + b * 0.114 < 128;
};

const COORDINATES = /^\s*(-?\d+(?:\.\d+)?)\s*[, ]\s*(-?\d+(?:\.\d+)?)\s*$/;
const SEARCH_ZOOM = 13;

interface Place {
  name: string;
  lat: number;
  lon: number;
}

const parseCoordinates = (text: string): Place | null => {
  const match = text.match(COORDINATES);
  if (!match) return null;
  const lat = Number(match[1]);
  const lon = Number(match[2]);
  if (Math.abs(lat) > 90 || Math.abs(lon) > 180) return null;
  return { name: `${lat}, ${lon}`, lat, lon };
};

const FIT_OPTIONS: L.FitBoundsOptions = { padding: [60, 60], maxZoom: 14 };

const markerIcon = (thumbnail: string | undefined, selected: boolean) =>
  L.divIcon({
    className: '',
    iconSize: [44, 44],
    iconAnchor: [22, 22],
    html: `<div class="${clsx(
      'w-11 h-11 rounded-lg overflow-hidden bg-surface shadow-lg border-2 transition-transform',
      selected ? 'border-accent scale-110' : 'border-white/80',
    )}">${thumbnail ? `<img src="${thumbnail}" class="w-full h-full object-cover" draggable="false" />` : ''}</div>`,
  });

export default function MapView({
  imageList,
  multiSelectedPaths,
  onImageClick,
  onImageDoubleClick,
  onRequestThumbnails,
  theme,
}: MapViewProps) {
  const { t } = useTranslation();
  const container = useRef<HTMLDivElement>(null);
  const map = useRef<L.Map | null>(null);
  const layer = useRef<L.LayerGroup | null>(null);
  const fitBounds = useRef<L.LatLngBounds | null>(null);
  const touched = useRef(false);
  const searchPin = useRef<L.CircleMarker | null>(null);
  const [ready, setReady] = useState(false);
  const [placing, setPlacing] = useState(false);
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<Place[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [dark, setDark] = useState(isDarkBackground);
  const locations = useMapStore((s) => s.locations);
  const loading = useMapStore((s) => s.loading);
  const thumbnails = useProcessStore((s) => s.thumbnails);

  const fitToPhotos = () => {
    const instance = map.current;
    if (!instance || touched.current || !fitBounds.current) return;
    const size = instance.getSize();
    if (size.x > 0 && size.y > 0) instance.fitBounds(fitBounds.current, FIT_OPTIONS);
  };

  const paths = useMemo(() => imageList.map((image) => image.path), [imageList]);
  const located = useMemo(
    () => paths.filter((path) => locations[path]).map((path) => [path, locations[path]] as [string, PhotoLocation]),
    [paths, locations],
  );
  const selected = useMemo(() => new Set(multiSelectedPaths), [multiSelectedPaths]);
  const selectedPaths = useMemo(() => paths.filter((path) => selected.has(path)), [paths, selected]);
  const removable = selectedPaths.filter((path) => locations[path]?.edited);

  useEffect(() => {
    void loadPhotoLocations(paths);
  }, [paths]);

  useEffect(() => setDark(isDarkBackground()), [theme]);

  useEffect(() => {
    const element = container.current;
    if (!element) return;
    let instance: L.Map | null = null;
    const create = () => {
      const created = L.map(element, { zoomControl: false, worldCopyJump: true }).setView([20, 0], 2);
      L.control.zoom({ position: 'bottomright' }).addTo(created);
      L.tileLayer(TILE_URL, { maxZoom: 19, attribution: ATTRIBUTION })
        .on('tileerror', (event) => console.warn('Map tile failed to load:', event.coords, String(event.error)))
        .addTo(created);
      layer.current = L.layerGroup().addTo(created);
      map.current = created;
      return created;
    };
    const touch = () => (touched.current = true);
    element.addEventListener('pointerdown', touch);
    element.addEventListener('wheel', touch, { passive: true });
    const observer = new ResizeObserver(() => {
      if (element.clientWidth === 0 || element.clientHeight === 0) return;
      if (instance) instance.invalidateSize();
      else {
        instance = create();
        setReady(true);
      }
      fitToPhotos();
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
      element.removeEventListener('pointerdown', touch);
      element.removeEventListener('wheel', touch);
      instance?.remove();
      map.current = null;
      layer.current = null;
    };
  }, []);

  useEffect(() => {
    const missing = located.map(([path]) => path).filter((path) => !thumbnails[path]);
    if (missing.length > 0) onRequestThumbnails?.(missing);
  }, [located, onRequestThumbnails]);

  useEffect(() => {
    const group = layer.current;
    if (!group) return;
    group.clearLayers();
    located.forEach(([path, location]) => {
      const marker = L.marker([location.lat, location.lon], {
        icon: markerIcon(thumbnails[path], selected.has(path)),
        zIndexOffset: selected.has(path) ? 1000 : 0,
      });
      marker.on('click', (event) => onImageClick(path, event.originalEvent));
      marker.on('dblclick', () => onImageDoubleClick(path));
      marker.addTo(group);
    });
    if (located.length > 0) {
      fitBounds.current = L.latLngBounds(located.map(([, l]) => [l.lat, l.lon]));
      fitToPhotos();
    }
  }, [ready, located, thumbnails, selected, onImageClick, onImageDoubleClick]);

  useEffect(() => {
    const instance = map.current;
    if (!instance || !placing) return;
    const place = (event: L.LeafletMouseEvent) => {
      const { lat, lng } = event.latlng.wrap();
      placeSelected(lat, lng);
    };
    instance.on('click', place);
    return () => {
      instance.off('click', place);
    };
  }, [ready, placing, selectedPaths, t]);

  useEffect(() => {
    if (selectedPaths.length === 0) setPlacing(false);
  }, [selectedPaths.length]);

  useEffect(() => {
    if (!placing) return;
    const onKey = (event: KeyboardEvent) => event.key === 'Escape' && setPlacing(false);
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [placing]);

  function placeSelected(lat: number, lon: number) {
    setPlacing(false);
    void setPhotoLocations(selectedPaths, { lat, lon }, t('library.map.placedPhotos', { n: selectedPaths.length }));
  }

  const goTo = (place: Place) => {
    setResults(null);
    setQuery(place.name);
    const instance = map.current;
    if (!instance) return;
    touched.current = true;
    searchPin.current?.remove();
    searchPin.current = L.circleMarker([place.lat, place.lon], {
      radius: 7,
      weight: 3,
      color: '#ffffff',
      fillColor: '#3b82f6',
      fillOpacity: 1,
      interactive: false,
    }).addTo(instance);
    instance.flyTo([place.lat, place.lon], Math.max(instance.getZoom(), SEARCH_ZOOM));
    if (placing) placeSelected(place.lat, place.lon);
  };

  const search = async () => {
    const text = query.trim();
    if (!text) return;
    const coordinates = parseCoordinates(text);
    if (coordinates) return goTo(coordinates);
    setSearching(true);
    try {
      setResults(await invoke<Place[]>(Invokes.SearchPlaces, { query: text }));
    } catch (err) {
      console.error('Place search failed:', err);
      setResults([]);
    } finally {
      setSearching(false);
    }
  };

  return (
    <div className="relative flex-1 min-h-0 m-2 rounded-lg overflow-hidden border border-border-color/20">
      <div
        ref={container}
        className={clsx(
          'absolute inset-0 z-0 bg-bg-secondary',
          dark && 'rapidraw-map-dark',
          placing && 'cursor-crosshair',
        )}
      />
      <div className="absolute top-3 left-3 right-3 z-[500] flex items-center gap-2 pointer-events-none">
        <div className="pointer-events-auto flex items-center gap-2 bg-bg-primary/90 backdrop-blur-sm rounded-lg shadow-lg px-3 h-9 text-sm text-text-secondary">
          {loading ? <Loader2 className="w-4 h-4 animate-spin" /> : <MapPin className="w-4 h-4" />}
          {t('library.map.located', { n: located.length, total: paths.length })}
        </div>
        <div className="pointer-events-auto relative w-72">
          <form
            className="flex items-center gap-2 bg-bg-primary/90 backdrop-blur-sm rounded-lg shadow-lg px-3 h-9"
            onSubmit={(event) => {
              event.preventDefault();
              void search();
            }}
          >
            {searching ? (
              <Loader2 className="w-4 h-4 shrink-0 animate-spin text-text-secondary" />
            ) : (
              <Search className="w-4 h-4 shrink-0 text-text-secondary" />
            )}
            <input
              value={query}
              onChange={(event) => {
                setQuery(event.target.value);
                setResults(null);
              }}
              onKeyDown={(event) => event.key === 'Escape' && setResults(null)}
              placeholder={t('library.map.searchPlaceholder')}
              className="flex-1 min-w-0 bg-transparent text-sm text-text-primary placeholder:text-text-secondary outline-none"
            />
          </form>
          {results && (
            <div className="absolute top-10 left-0 right-0 bg-bg-primary rounded-lg shadow-lg overflow-hidden text-sm">
              {results.length === 0 ? (
                <div className="px-3 py-2 text-text-secondary">{t('library.map.noPlaces')}</div>
              ) : (
                results.map((place) => (
                  <button
                    key={`${place.lat},${place.lon}`}
                    className="block w-full text-left px-3 py-2 text-text-primary hover:bg-surface truncate"
                    onClick={() => goTo(place)}
                    title={place.name}
                  >
                    {place.name}
                  </button>
                ))
              )}
            </div>
          )}
        </div>
        <div className="flex-1" />
        {placing ? (
          <div className="pointer-events-auto flex items-center gap-2 bg-accent text-button-text rounded-lg shadow-lg pl-3 pr-1 h-9 text-sm font-medium">
            {t('library.map.placingHint', { n: selectedPaths.length })}
            <button
              className="p-1 rounded-md hover:bg-black/10"
              onClick={() => setPlacing(false)}
              data-tooltip={t('library.header.cancel')}
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        ) : (
          selectedPaths.length > 0 && (
            <div className="pointer-events-auto flex items-center gap-2">
              {removable.length > 0 && (
                <Button
                  className="h-9 py-0! px-3! gap-1.5! text-sm! bg-bg-primary/90! text-text-primary! shadow-lg"
                  onClick={() =>
                    void setPhotoLocations(removable, null, t('library.map.removedLocation', { n: removable.length }))
                  }
                  data-tooltip={t('library.map.removeLocationTooltip')}
                >
                  <MapPinOff className="w-4 h-4" />
                  {t('library.map.removeLocation', { n: removable.length })}
                </Button>
              )}
              <Button className="h-9 py-0! px-3! gap-1.5! text-sm! shadow-lg" onClick={() => setPlacing(true)}>
                <MapPin className="w-4 h-4" />
                {t('library.map.placeSelected', { n: selectedPaths.length })}
              </Button>
            </div>
          )
        )}
      </div>
      {!loading && located.length === 0 && selectedPaths.length === 0 && (
        <div className="absolute inset-x-0 bottom-10 z-[500] flex justify-center pointer-events-none">
          <div className="bg-bg-primary/90 backdrop-blur-sm rounded-lg shadow-lg px-4 py-2 text-sm text-text-secondary">
            {t('library.map.emptyHint')}
          </div>
        </div>
      )}
    </div>
  );
}
