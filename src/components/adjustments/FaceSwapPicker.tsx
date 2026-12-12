import { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import clsx from 'clsx';
import { FolderOpen, X } from 'lucide-react';
import Text from '../ui/Text';
import { TextVariants } from '../../types/typography';
import { useSortedLibrary } from '../../hooks/useSortedLibrary';
import { useProcessStore } from '../../store/useProcessStore';

interface FaceSwapPickerProps {
  // The photo being edited, shown in place so the photos taken around it are easy to find.
  currentPath: string | null;
  isOpen: boolean;
  onBrowse(): void;
  onClose(): void;
  onPick(path: string): void;
  selectedPath: string | null;
}

const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;

const THUMBNAIL_REQUEST_DELAY_MS = 120;

export default function FaceSwapPicker({
  currentPath,
  isOpen,
  onBrowse,
  onClose,
  onPick,
  selectedPath,
}: FaceSwapPickerProps) {
  const { t } = useTranslation();
  const { displayList } = useSortedLibrary();
  const [show, setShow] = useState(false);
  const [isMounted, setIsMounted] = useState(false);
  const gridRef = useRef<HTMLDivElement>(null);

  // Only real files can give a face: virtual copies share their file with the original
  // and cloud placeholders are not on disk yet.
  const images = useMemo(
    () => displayList.filter((image) => !image.is_virtual_copy && !image.is_cloud_placeholder),
    [displayList],
  );

  useEffect(() => {
    if (isOpen) {
      setIsMounted(true);
      const timer = setTimeout(() => setShow(true), 10);
      return () => clearTimeout(timer);
    }
    setShow(false);
    const timer = setTimeout(() => setIsMounted(false), 300);
    return () => clearTimeout(timer);
  }, [isOpen]);

  // Escape closes the picker without reaching the editor, which would leave the image.
  useEffect(() => {
    if (!isOpen) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopImmediatePropagation();
      onClose();
    };
    window.addEventListener('keydown', handleKeyDown, true);
    return () => window.removeEventListener('keydown', handleKeyDown, true);
  }, [isOpen, onClose]);

  // Opens on the photo being edited, with its neighbours around it.
  useEffect(() => {
    if (!isMounted || !isOpen) return;
    const anchor = selectedPath ?? currentPath;
    const tile = anchor ? gridRef.current?.querySelector<HTMLElement>(`[data-path="${CSS.escape(anchor)}"]`) : null;
    tile?.scrollIntoView({ block: 'center' });
    const firstChoice =
      tile && !tile.hasAttribute('disabled')
        ? tile
        : ((tile?.nextElementSibling ?? tile?.previousElementSibling) as HTMLElement | null);
    firstChoice?.focus({ preventScroll: true });
  }, [isMounted, isOpen, currentPath, selectedPath]);

  // Thumbnails are asked for as their tiles scroll into view.
  useEffect(() => {
    const grid = gridRef.current;
    if (!isMounted || !grid) return;
    const pending = new Set<string>();
    let timer: ReturnType<typeof setTimeout> | null = null;
    const flush = () => {
      timer = null;
      const { thumbnails } = useProcessStore.getState();
      const paths = Array.from(pending).filter((path) => !thumbnails[path]);
      pending.clear();
      if (paths.length > 0) invoke('update_thumbnail_queue', { paths }).catch(console.error);
    };
    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          const path = (entry.target as HTMLElement).dataset.path;
          if (entry.isIntersecting && path && !useProcessStore.getState().thumbnails[path]) pending.add(path);
        });
        if (pending.size > 0 && !timer) timer = setTimeout(flush, THUMBNAIL_REQUEST_DELAY_MS);
      },
      { root: grid, rootMargin: '200px' },
    );
    grid.querySelectorAll('[data-path]').forEach((tile) => observer.observe(tile));
    return () => {
      observer.disconnect();
      if (timer) clearTimeout(timer);
    };
  }, [isMounted, images]);

  // Arrow keys move between photos the way they sit in the grid.
  const handleGridKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const steps: Record<string, number> = { ArrowLeft: -1, ArrowRight: 1 };
    const grid = gridRef.current;
    const active = document.activeElement as HTMLElement | null;
    if (!grid || !active?.dataset.path) return;
    const tiles = Array.from(grid.querySelectorAll<HTMLElement>('[data-path]'));
    const index = tiles.indexOf(active);
    if (index < 0) return;
    const columns = Math.max(1, Math.round(grid.clientWidth / active.offsetWidth));
    const step = steps[e.key] ?? (e.key === 'ArrowUp' ? -columns : e.key === 'ArrowDown' ? columns : 0);
    if (step === 0) return;
    e.preventDefault();
    let next = index + step;
    while (tiles[next]?.hasAttribute('disabled')) next += Math.sign(step);
    tiles[next]?.focus();
    tiles[next]?.scrollIntoView({ block: 'nearest' });
  };

  if (!isMounted) return null;

  const content = (
    <div
      aria-modal="true"
      className={clsx(
        'fixed inset-0 flex items-center justify-center z-50 bg-black/30 backdrop-blur-xs transition-opacity duration-300 ease-in-out',
        show ? 'opacity-100' : 'opacity-0',
      )}
      onClick={onClose}
      role="dialog"
    >
      <div
        className={clsx(
          'bg-surface rounded-lg shadow-xl p-5 w-[90vw] max-w-5xl h-[80vh] flex flex-col gap-4 transform transition-all duration-300 ease-out',
          show ? 'scale-100 opacity-100 translate-y-0' : 'scale-95 opacity-0 -translate-y-4',
        )}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-3">
          <Text variant={TextVariants.title} className="grow">
            {t('adjustments.effects.facialRefineSwapPickerTitle')}
          </Text>
          <button
            className="flex items-center gap-2 px-3 py-1.5 rounded-md bg-bg-primary hover:bg-card-active text-text-primary transition-colors"
            onClick={onBrowse}
          >
            <FolderOpen size={16} />
            <Text variant={TextVariants.label}>{t('adjustments.effects.facialRefineSwapBrowse')}</Text>
          </button>
          <button
            aria-label={t('adjustments.effects.facialRefineSwapCancel')}
            className="p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-card-active transition-colors"
            onClick={onClose}
          >
            <X size={18} />
          </button>
        </div>

        <div
          ref={gridRef}
          className="grow overflow-y-auto grid grid-cols-[repeat(auto-fill,minmax(140px,1fr))] content-start gap-2 p-1"
          onKeyDown={handleGridKeyDown}
        >
          {images.map((image) => (
            <PickerTile
              key={image.path}
              isCurrent={image.path === currentPath}
              isSelected={image.path === selectedPath}
              onPick={onPick}
              path={image.path}
            />
          ))}
        </div>
      </div>
    </div>
  );

  return createPortal(content, document.body);
}

interface PickerTileProps {
  isCurrent: boolean;
  isSelected: boolean;
  onPick(path: string): void;
  path: string;
}

function PickerTile({ isCurrent, isSelected, onPick, path }: PickerTileProps) {
  const { t } = useTranslation();
  const thumbnail = useProcessStore((state) => state.thumbnails[path]);
  const name = fileName(path);

  return (
    <button
      className={clsx(
        'group flex flex-col gap-1 p-1.5 rounded-md text-left outline-none transition-colors',
        'focus-visible:ring-2 focus-visible:ring-accent',
        isCurrent ? 'cursor-default ring-2 ring-text-secondary/60' : 'hover:bg-card-active',
        isSelected && 'ring-2 ring-accent',
      )}
      data-path={path}
      data-tooltip={isCurrent ? t('adjustments.effects.facialRefineSwapCurrent') : name}
      disabled={isCurrent}
      onClick={() => onPick(path)}
    >
      <div className="relative w-full aspect-square rounded bg-bg-primary overflow-hidden">
        {thumbnail && (
          <img
            alt={name}
            className={clsx('w-full h-full object-contain', isCurrent && 'opacity-60')}
            draggable={false}
            loading="lazy"
            src={thumbnail}
          />
        )}
        {isCurrent && (
          <span className="absolute bottom-1 left-1 px-1.5 py-0.5 rounded bg-black/70 text-white text-[10px] uppercase tracking-wide">
            {t('adjustments.effects.facialRefineSwapCurrent')}
          </span>
        )}
      </div>
      <Text variant={TextVariants.small} className="block truncate text-text-secondary group-hover:text-text-primary">
        {name}
      </Text>
    </button>
  );
}
