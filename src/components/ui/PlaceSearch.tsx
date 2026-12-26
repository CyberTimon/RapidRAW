import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { Loader2, Search } from 'lucide-react';
import clsx from 'clsx';
import { Invokes } from '../../types/invokes';

export interface Place {
  name: string;
  lat: number;
  lon: number;
}

const COORDINATES = /^\s*(-?\d+(?:\.\d+)?)\s*[, ]\s*(-?\d+(?:\.\d+)?)\s*$/;
const MIN_QUERY_LENGTH = 3;
const TYPING_DELAY_MS = 450;

const parseCoordinates = (text: string): Place | null => {
  const match = text.match(COORDINATES);
  if (!match) return null;
  const lat = Number(match[1]);
  const lon = Number(match[2]);
  if (Math.abs(lat) > 90 || Math.abs(lon) > 180) return null;
  return { name: `${lat}, ${lon}`, lat, lon };
};

interface SearchArea {
  lat: number;
  lon: number;
  latSpan: number;
  lonSpan: number;
}

interface PlaceSearchProps {
  onPick(place: Place): void;
  area?(): SearchArea | null;
  className?: string;
  autoFocus?: boolean;
}

export default function PlaceSearch({ onPick, area, className, autoFocus }: PlaceSearchProps) {
  const { t } = useTranslation();
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<Place[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [active, setActive] = useState(0);
  const picked = useRef('');

  useEffect(() => {
    const text = query.trim();
    if (text === picked.current) return;
    const coordinates = parseCoordinates(text);
    if (coordinates) {
      setResults([coordinates]);
      return;
    }
    if (text.length < MIN_QUERY_LENGTH) {
      setResults(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      setSearching(true);
      invoke<Place[]>(Invokes.SearchPlaces, { query: text, near: area?.() ?? null })
        .then((places) => !cancelled && setResults(places))
        .catch((err) => {
          console.error('Place search failed:', err);
          if (!cancelled) setResults([]);
        })
        .finally(() => !cancelled && setSearching(false));
    }, TYPING_DELAY_MS);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [query, area]);

  useEffect(() => setActive(0), [results]);

  const pick = (place: Place) => {
    picked.current = place.name;
    setQuery(place.name);
    setResults(null);
    onPick(place);
  };

  return (
    <div className={clsx('relative z-[1000]', className)}>
      <div className="flex items-center gap-2 bg-bg-primary/90 backdrop-blur-sm rounded-lg shadow-lg px-3 h-9">
        {searching ? (
          <Loader2 className="w-4 h-4 shrink-0 animate-spin text-text-secondary" />
        ) : (
          <Search className="w-4 h-4 shrink-0 text-text-secondary" />
        )}
        <input
          value={query}
          autoFocus={autoFocus}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (!results?.length) return;
            if (event.key === 'ArrowDown') setActive((index) => Math.min(index + 1, results.length - 1));
            else if (event.key === 'ArrowUp') setActive((index) => Math.max(index - 1, 0));
            else if (event.key === 'Enter') pick(results[active]);
            else if (event.key === 'Escape') setResults(null);
            else return;
            event.preventDefault();
            event.stopPropagation();
          }}
          placeholder={t('library.map.searchPlaceholder')}
          className="flex-1 min-w-0 bg-transparent text-sm text-text-primary placeholder:text-text-secondary outline-none"
        />
      </div>
      {results && (
        <div className="absolute top-10 left-0 right-0 z-10 bg-bg-primary rounded-lg shadow-lg overflow-hidden text-sm">
          {results.length === 0 ? (
            <div className="px-3 py-2 text-text-secondary">{t('library.map.noPlaces')}</div>
          ) : (
            results.map((place, index) => (
              <button
                key={`${place.lat},${place.lon}`}
                className={clsx(
                  'block w-full text-left px-3 py-2 text-text-primary truncate',
                  index === active ? 'bg-surface' : 'hover:bg-surface',
                )}
                onMouseEnter={() => setActive(index)}
                onClick={() => pick(place)}
                title={place.name}
              >
                {place.name}
              </button>
            ))
          )}
        </div>
      )}
    </div>
  );
}
