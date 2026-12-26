import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import L from 'leaflet';
import { MapPinOff } from 'lucide-react';
import clsx from 'clsx';
import Button from '../ui/Button';
import PlaceSearch, { Place } from '../ui/PlaceSearch';
import { useModalGate } from '../../store/useUIStore';
import { loadPhotoLocations, useMapStore } from '../../store/useMapStore';
import { setPhotoLocations } from '../../utils/libraryOps';
import { createBaseMap, invertsDarkTiles, isDarkBackground, searchPinStyle, visibleArea } from '../../utils/baseMap';

const PLACE_ZOOM = 13;

interface LocationModalProps {
  isOpen: boolean;
  onClose(): void;
  paths: Array<string>;
}

export default function LocationModal({ isOpen, onClose, paths }: LocationModalProps) {
  const { t } = useTranslation();
  const container = useRef<HTMLDivElement>(null);
  const map = useRef<L.Map | null>(null);
  const searchArea = useCallback(() => visibleArea(map.current), []);
  const pinMarker = useRef<L.CircleMarker | null>(null);
  const [pin, setPin] = useState<{ lat: number; lon: number } | null>(null);
  const locations = useMapStore((s) => s.locations);
  const removable = paths.filter((path) => locations[path]?.edited);
  useModalGate(isOpen, onClose);

  useEffect(() => {
    if (!isOpen) return;
    setPin(null);
    void loadPhotoLocations(paths);
  }, [isOpen, paths]);

  useEffect(() => {
    const element = container.current;
    if (!isOpen || !element) return;
    const instance = createBaseMap(element);
    map.current = instance;
    instance.on('click', (event: L.LeafletMouseEvent) => {
      const { lat, lng } = event.latlng.wrap();
      setPin({ lat, lon: lng });
    });
    const known = paths.map((path) => useMapStore.getState().locations[path]).find(Boolean);
    if (known) instance.setView([known.lat, known.lon], PLACE_ZOOM);
    const observer = new ResizeObserver(() => instance.invalidateSize());
    observer.observe(element);
    return () => {
      observer.disconnect();
      instance.remove();
      map.current = null;
      pinMarker.current = null;
    };
  }, [isOpen, paths]);

  useEffect(() => {
    const instance = map.current;
    if (!instance) return;
    pinMarker.current?.remove();
    pinMarker.current = pin ? L.circleMarker([pin.lat, pin.lon], searchPinStyle).addTo(instance) : null;
  }, [pin]);

  const goTo = (place: Place) => {
    setPin({ lat: place.lat, lon: place.lon });
    map.current?.setView([place.lat, place.lon], Math.max(map.current.getZoom(), PLACE_ZOOM));
  };

  const apply = () => {
    if (!pin) return;
    void setPhotoLocations(paths, pin, t('library.map.placedPhotos', { n: paths.length }));
    onClose();
  };

  if (!isOpen) return null;

  return (
    <div
      className="fixed inset-0 flex items-center justify-center z-50 bg-black/30 backdrop-blur-xs"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
    >
      <div
        className="bg-surface rounded-lg shadow-xl p-5 w-full max-w-3xl flex flex-col gap-3"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="text-lg font-semibold text-text-primary">
          {t('modals.location.title', { count: paths.length, n: paths.length })}
        </div>
        <PlaceSearch onPick={goTo} area={searchArea} autoFocus />
        <div
          ref={container}
          className={clsx(
            'h-96 isolate rounded-lg overflow-hidden bg-bg-secondary cursor-crosshair',
            invertsDarkTiles && isDarkBackground() && 'rapidraw-map-dark',
          )}
        />
        <div className="text-sm text-text-secondary">{t('modals.location.hint')}</div>
        <div className="flex items-center gap-2">
          {removable.length > 0 && (
            <Button
              className="bg-transparent! text-text-secondary! gap-1.5!"
              onClick={() => {
                void setPhotoLocations(removable, null, t('library.map.removedLocation', { n: removable.length }));
                onClose();
              }}
              data-tooltip={t('library.map.removeLocationTooltip')}
            >
              <MapPinOff className="w-4 h-4" />
              {t('library.map.removeLocation', { n: removable.length })}
            </Button>
          )}
          <div className="flex-1" />
          <Button className="bg-bg-primary! text-text-primary!" onClick={onClose}>
            {t('library.header.cancel')}
          </Button>
          <Button disabled={!pin} onClick={apply}>
            {t('modals.location.apply', { n: paths.length })}
          </Button>
        </div>
      </div>
    </div>
  );
}
