import React, { useEffect, useRef, useState, useMemo, useCallback } from 'react';
import { MapContainer, TileLayer } from 'react-leaflet';
import { invoke } from '@tauri-apps/api/core';
import { MapPin } from 'lucide-react';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import L from '../../../utils/leaflet-setup';
import { ImageFile } from '../../../types/library';
import { SelectedImage } from '../../../types/editor';
import { Invokes } from '../../../types/invokes';
import { useProcessStore } from '../../../store/useProcessStore';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useEditorStore } from '../../../store/useEditorStore';
import { getImageGps, getImageTimestamp, GeoLocation } from '../../../utils/gpsUtils';
import { MAP_LAYERS, MapPhotoItem, MapStyle, createPhotoDragAvatar } from './map/mapPins';
import { PhotoClusterLayer } from './map/PhotoClusterLayer';
import { MapControls } from './map/MapControls';
import { UnlocatedDock } from './map/UnlocatedDock';
import { useMapGps } from './map/useMapGps';

export type { MapStyle } from './map/mapPins';

const MAP_STYLE_STORAGE_KEY = 'rapidraw_map_tile_style';
const MAP_SHOW_THUMBNAILS_STORAGE_KEY = 'rapidraw_map_show_thumbnails';
const MAP_DOCK_OPEN_STORAGE_KEY = 'rapidraw_map_dock_open';
const MAP_DOCK_WIDTH_STORAGE_KEY = 'rapidraw_map_dock_width';

function getInitialMapStyle(): MapStyle {
  try {
    const saved = localStorage.getItem(MAP_STYLE_STORAGE_KEY);
    if (saved && (saved === 'dark' || saved === 'osm' || saved === 'satellite')) {
      return saved as MapStyle;
    }
  } catch (e) {
    console.error('Failed to read map style from localStorage', e);
  }
  return 'dark';
}

function getInitialShowThumbnails(): boolean {
  try {
    const saved = localStorage.getItem(MAP_SHOW_THUMBNAILS_STORAGE_KEY);
    if (saved !== null) {
      return saved === 'true';
    }
  } catch (e) {
    console.error('Failed to read show thumbnails setting from localStorage', e);
  }
  return true;
}

function getInitialDockOpen(): boolean {
  try {
    const saved = localStorage.getItem(MAP_DOCK_OPEN_STORAGE_KEY);
    if (saved !== null) {
      return saved === 'true';
    }
  } catch (e) {
    console.error('Failed to read dock open setting from localStorage', e);
  }
  return true;
}

function getInitialDockWidth(): number {
  try {
    const saved = localStorage.getItem(MAP_DOCK_WIDTH_STORAGE_KEY);
    if (saved !== null) {
      const parsed = parseInt(saved, 10);
      if (!isNaN(parsed) && parsed >= 160 && parsed <= 550) {
        return parsed;
      }
    }
  } catch (e) {
    console.error('Failed to read dock width setting from localStorage', e);
  }
  return 260;
}

export interface MapViewProps {
  imageList: Array<ImageFile>;
  activePath: string | null;
  multiSelectedPaths: Array<string>;
  currentFolderPath?: string | null;
  onImageClick(path: string, event: React.MouseEvent | MouseEvent): void;
  onImageDoubleClick(path: string): void;
  onContextMenu(event: React.MouseEvent | MouseEvent, path: string): void;
  onEmptyAreaContextMenu?(event: React.MouseEvent | MouseEvent): void;
  onRequestThumbnails?(paths: string[]): void;
}

export default function MapView(props: MapViewProps) {
  const {
    imageList,
    activePath,
    multiSelectedPaths,
    currentFolderPath,
    onImageClick,
    onImageDoubleClick,
    onContextMenu,
    onRequestThumbnails,
  } = props;

  const { t } = useTranslation();

  const [tileStyle, setTileStyle] = useState<MapStyle>(getInitialMapStyle);
  const [showThumbnailCards, setShowThumbnailCards] = useState<boolean>(getInitialShowThumbnails);
  const [isDockOpen, setIsDockOpen] = useState<boolean>(getInitialDockOpen);
  const [dockWidth, setDockWidth] = useState<number>(getInitialDockWidth);
  const [selectedDockPaths, setSelectedDockPaths] = useState<Set<string>>(new Set());
  const [repositioningPhotoPath, setRepositioningPhotoPath] = useState<string | null>(null);
  const [isDraggingOverMap, setIsDraggingOverMap] = useState<boolean>(false);
  const [isDraggingOverUnlocatedDock, setIsDraggingOverUnlocatedDock] = useState<boolean>(false);
  const unlocatedDockRef = useRef<HTMLDivElement | null>(null);
  const [mapContextMenu, setMapContextMenu] = useState<{
    x: number;
    y: number;
    lat: number;
    lon: number;
    targetPaths: string[];
  } | null>(null);

  const exifByPath = useLibraryStore((s) => s.exifByPath);
  const editorSelectedPath = useEditorStore((s) => s.selectedImage?.path);
  const libraryActivePath = useLibraryStore((s) => s.libraryActivePath);

  const requestedExifRef = useRef<Set<string>>(new Set());
  const mapRef = useRef<L.Map | null>(null);
  const isResizing = useRef(false);
  const [isResizingState, setIsResizingState] = useState(false);
  const dockWidthRef = useRef(dockWidth);
  const resizeStartXRef = useRef<number>(0);
  const resizeStartWidthRef = useRef<number>(dockWidth);
  const resizeRafRef = useRef<number | null>(null);
  const pendingDockWidthRef = useRef<number>(dockWidth);

  useEffect(() => {
    dockWidthRef.current = dockWidth;
  }, [dockWidth]);

  const dockListContainerRef = useRef<HTMLDivElement>(null);
  const [dockListHeight, setDockListHeight] = useState(0);

  useEffect(() => {
    const updateHeight = () => {
      if (dockListContainerRef.current) {
        setDockListHeight(dockListContainerRef.current.clientHeight);
      }
    };
    updateHeight();

    let ro: ResizeObserver | null = null;
    if (dockListContainerRef.current && typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(() => updateHeight());
      ro.observe(dockListContainerRef.current);
    }

    window.addEventListener('resize', updateHeight);
    return () => {
      window.removeEventListener('resize', updateHeight);
      if (ro) ro.disconnect();
    };
  }, [isDockOpen]);

  const handleTileStyleChange = useCallback((style: MapStyle) => {
    setTileStyle(style);
    try {
      localStorage.setItem(MAP_STYLE_STORAGE_KEY, style);
    } catch (e) {
      console.error('Failed to save map style to localStorage', e);
    }
  }, []);

  const handleToggleThumbnailCards = useCallback(() => {
    setShowThumbnailCards((prev) => {
      const next = !prev;
      try {
        localStorage.setItem(MAP_SHOW_THUMBNAILS_STORAGE_KEY, String(next));
      } catch (e) {
        console.error('Failed to save show thumbnails setting to localStorage', e);
      }
      return next;
    });
  }, []);

  const handleToggleDock = useCallback(() => {
    setIsDockOpen((prev) => {
      const next = !prev;
      try {
        localStorage.setItem(MAP_DOCK_OPEN_STORAGE_KEY, String(next));
      } catch (e) {
        console.error('Failed to save dock open setting to localStorage', e);
      }
      return next;
    });
  }, []);

  const handleCloseDock = useCallback(() => {
    setIsDockOpen(false);
  }, []);

  useEffect(() => {
    const timer = setTimeout(() => {
      mapRef.current?.invalidateSize();
    }, 220);
    return () => clearTimeout(timer);
  }, [isDockOpen, dockWidth]);

  // Throttle dock resize state updates via requestAnimationFrame
  const resize = useCallback((mouseMoveEvent: MouseEvent) => {
    if (!isResizing.current) return;
    const deltaX = resizeStartXRef.current - mouseMoveEvent.clientX;
    const newWidth = Math.max(160, Math.min(550, resizeStartWidthRef.current + deltaX));
    dockWidthRef.current = newWidth;
    pendingDockWidthRef.current = newWidth;

    if (resizeRafRef.current === null) {
      resizeRafRef.current = requestAnimationFrame(() => {
        resizeRafRef.current = null;
        setDockWidth(pendingDockWidthRef.current);
      });
    }
  }, []);

  const stopResizing = useCallback(() => {
    if (!isResizing.current) return;
    isResizing.current = false;
    setIsResizingState(false);
    if (resizeRafRef.current !== null) {
      cancelAnimationFrame(resizeRafRef.current);
      resizeRafRef.current = null;
      setDockWidth(dockWidthRef.current);
    }
    document.body.style.cursor = '';
    document.body.style.userSelect = '';
    document.removeEventListener('mousemove', resize);
    document.removeEventListener('mouseup', stopResizing);
    try {
      localStorage.setItem(MAP_DOCK_WIDTH_STORAGE_KEY, String(dockWidthRef.current));
    } catch (e) {
      console.error('Failed to save dock width to localStorage', e);
    }
    mapRef.current?.invalidateSize();
  }, [resize]);

  const startResizing = useCallback(
    (mouseDownEvent: React.MouseEvent) => {
      mouseDownEvent.preventDefault();
      resizeStartXRef.current = mouseDownEvent.clientX;
      resizeStartWidthRef.current = dockWidthRef.current;
      isResizing.current = true;
      setIsResizingState(true);
      document.body.style.cursor = 'col-resize';
      document.body.style.userSelect = 'none';
      document.addEventListener('mousemove', resize);
      document.addEventListener('mouseup', stopResizing);
    },
    [resize, stopResizing],
  );

  useEffect(() => {
    return () => {
      if (resizeRafRef.current !== null) {
        cancelAnimationFrame(resizeRafRef.current);
        resizeRafRef.current = null;
      }
      document.body.style.cursor = '';
      document.body.style.userSelect = '';
      document.removeEventListener('mousemove', resize);
      document.removeEventListener('mouseup', stopResizing);
    };
  }, [resize, stopResizing]);

  useEffect(() => {
    const handleWindowClick = () => setMapContextMenu(null);
    window.addEventListener('click', handleWindowClick);
    return () => window.removeEventListener('click', handleWindowClick);
  }, []);

  const imageByPath = useMemo(() => {
    const map = new Map<string, ImageFile>();
    for (const img of imageList) {
      map.set(img.path, img);
    }
    return map;
  }, [imageList]);

  const effectiveSelectedPath = useMemo(() => {
    return (
      activePath ||
      libraryActivePath ||
      editorSelectedPath ||
      (multiSelectedPaths && multiSelectedPaths.length > 0 ? multiSelectedPaths[0] : null) ||
      null
    );
  }, [activePath, libraryActivePath, editorSelectedPath, multiSelectedPaths]);

  const requestQueueRef = useRef<Set<string>>(new Set());
  const requestTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const queueThumbnailRequest = useCallback(
    (path: string) => {
      if (!onRequestThumbnails) return;
      if (useProcessStore.getState().thumbnails[path]) return;
      requestQueueRef.current.add(path);
      if (!requestTimeoutRef.current) {
        requestTimeoutRef.current = setTimeout(() => {
          const paths = Array.from(requestQueueRef.current);
          if (paths.length > 0) {
            onRequestThumbnails(paths);
            requestQueueRef.current.clear();
          }
          requestTimeoutRef.current = null;
        }, 50);
      }
    },
    [onRequestThumbnails],
  );

  const handlePathsGpsUpdated = useCallback((paths: string[]) => {
    setSelectedDockPaths((prev) => {
      const next = new Set(prev);
      paths.forEach((p) => next.delete(p));
      return next;
    });
  }, []);

  const { canUndo, resetUndo, applyGpsToPhotos, handleUndoGps } = useMapGps({
    imageByPath,
    onPathsUpdated: handlePathsGpsUpdated,
  });

  useEffect(() => {
    requestedExifRef.current.clear();
    setSelectedDockPaths(new Set());
    setRepositioningPhotoPath(null);
    setMapContextMenu(null);
    resetUndo();
  }, [currentFolderPath, resetUndo]);

  // Fallback EXIF loader: does not depend on exifByPath so chunk updates never self-cancel,
  // and skips any paths already populated by useAppNavigation's loader before each chunk.
  useEffect(() => {
    if (imageList.length === 0) return;

    const currentExifMap = useLibraryStore.getState().exifByPath;
    const candidates = imageList
      .filter((img) => !img.exif && !currentExifMap?.[img.path] && !requestedExifRef.current.has(img.path))
      .map((img) => img.path);

    if (candidates.length === 0) return;

    let isCancelled = false;
    const loadExif = async () => {
      const chunkSize = 100;

      for (let i = 0; i < candidates.length; i += chunkSize) {
        if (isCancelled) break;

        // Re-check store before each chunk so we don't duplicate reads already completed by useAppNavigation
        const latestExif = useLibraryStore.getState().exifByPath;
        const chunk = candidates
          .slice(i, i + chunkSize)
          .filter((p) => !latestExif?.[p] && !requestedExifRef.current.has(p));

        if (chunk.length === 0) continue;
        chunk.forEach((p) => requestedExifRef.current.add(p));

        try {
          const chunkExif = await invoke<Record<string, Record<string, string>>>(Invokes.ReadExifForPaths, {
            paths: chunk,
          });
          if (isCancelled) break;

          useLibraryStore.getState().setLibrary((state) => ({
            exifByPath: { ...state.exifByPath, ...chunkExif },
          }));
        } catch (err) {
          console.error('Failed to read EXIF for MapView:', err);
        }
      }
    };

    loadExif();
    return () => {
      isCancelled = true;
    };
  }, [imageList, currentFolderPath]);

  const { geotaggedPhotos, unlocatedPhotos, totalPhotos, geotaggedCount } = useMemo(() => {
    const items: MapPhotoItem[] = [];
    const unlocated: ImageFile[] = [];

    for (const img of imageList) {
      const exifOverride = exifByPath?.[img.path];
      const gps: GeoLocation | null = getImageGps(img, exifOverride);
      if (gps) {
        const filename = img.path.split(/[\\/]/).pop() || '';
        const timestamp = getImageTimestamp(img, exifOverride);
        const hasNative = exifOverride?.HasNativeGPS === 'true' || img.exif?.HasNativeGPS === 'true';
        const isModified = exifOverride?.IsGpsModified === 'true' || img.exif?.IsGpsModified === 'true';

        items.push({
          id: img.path,
          path: img.path,
          filename,
          lat: gps.lat,
          lon: gps.lon,
          timestamp,
          isRaw: img.is_raw,
          image: img,
          hasNativeGps: hasNative,
          isGpsModified: isModified,
        });
      } else {
        unlocated.push(img);
      }
    }
    return {
      geotaggedPhotos: items,
      unlocatedPhotos: unlocated,
      totalPhotos: imageList.length,
      geotaggedCount: items.length,
    };
  }, [imageList, exifByPath]);

  const handleMovePhoto = useCallback(
    async (draggedPaths: string[] | string, lat: number, lon: number) => {
      const paths = Array.isArray(draggedPaths) ? draggedPaths : [draggedPaths];
      if (paths.length === 0) return;
      await applyGpsToPhotos(paths, lat, lon);
    },
    [applyGpsToPhotos],
  );

  const handleMapDrop = useCallback(
    async (e: React.DragEvent) => {
      e.preventDefault();
      setIsDraggingOverMap(false);
      if (!mapRef.current) return;

      try {
        const rawData = e.dataTransfer.getData('application/json') || e.dataTransfer.getData('text/plain');
        if (!rawData) return;
        const parsed = JSON.parse(rawData);
        const pathsToGeotag: string[] = Array.isArray(parsed?.paths) ? parsed.paths : [];
        if (pathsToGeotag.length === 0) return;

        const container = mapRef.current.getContainer();
        const rect = container.getBoundingClientRect();
        const point = L.point(e.clientX - rect.left, e.clientY - rect.top);
        const latLng = mapRef.current.containerPointToLatLng(point);

        const lat = latLng.lat;
        const lon = ((((latLng.lng + 180) % 360) + 360) % 360) - 180;

        await applyGpsToPhotos(pathsToGeotag, lat, lon);

        mapRef.current.panTo([lat, lon], { animate: true, duration: 0.4 });

        if (pathsToGeotag.length > 0) {
          useLibraryStore.getState().setLibrary({
            multiSelectedPaths: pathsToGeotag,
            libraryActivePath: pathsToGeotag[0],
            selectionAnchorPath: pathsToGeotag[0],
          });
          const photoObj = imageByPath.get(pathsToGeotag[0]);
          if (photoObj) {
            useEditorStore.getState().setEditor({ selectedImage: photoObj as unknown as SelectedImage });
          }
        }
      } catch (err) {
        console.error('Failed to handle drop on map', err);
      }
    },
    [applyGpsToPhotos, imageByPath],
  );

  const handleRepositionSelect = useCallback(
    async (lat: number, lon: number) => {
      if (!repositioningPhotoPath) return;
      const targetPath = repositioningPhotoPath;
      setRepositioningPhotoPath(null);
      await applyGpsToPhotos([targetPath], lat, lon);
      toast.success(
        t('library.map.repositionedSuccess', {
          defaultValue: 'Photo repositioned successfully',
        }),
      );
    },
    [repositioningPhotoPath, applyGpsToPhotos, t],
  );

  const isInternalDockSelectionRef = useRef(false);
  const dockSelectionAnchorRef = useRef<string | null>(null);

  const handleUnlocatePhoto = useCallback(
    async (draggedPaths: string[]) => {
      if (draggedPaths.length === 0) return;
      await applyGpsToPhotos(draggedPaths, null, null);
      isInternalDockSelectionRef.current = true;
      setSelectedDockPaths(new Set(draggedPaths));
      dockSelectionAnchorRef.current = draggedPaths[0];
      useLibraryStore.getState().setLibrary({
        multiSelectedPaths: draggedPaths,
        libraryActivePath: draggedPaths[0],
        selectionAnchorPath: draggedPaths[0],
      });
      const photoObj = imageByPath.get(draggedPaths[0]);
      if (photoObj) {
        useEditorStore.getState().setEditor({ selectedImage: photoObj as unknown as SelectedImage });
      }
    },
    [applyGpsToPhotos, imageByPath],
  );

  const handleMapPhotoSelect = useCallback(
    (path: string, e?: MouseEvent | React.MouseEvent) => {
      setSelectedDockPaths(new Set());
      dockSelectionAnchorRef.current = null;
      setRepositioningPhotoPath(null);

      const photoObj = imageByPath.get(path);
      if (photoObj) {
        useEditorStore.getState().setEditor({ selectedImage: photoObj as unknown as SelectedImage });
      }

      if (e && onImageClick) {
        onImageClick(path, e as unknown as React.MouseEvent);
      } else {
        useLibraryStore.getState().setLibrary({
          multiSelectedPaths: [path],
          libraryActivePath: path,
          selectionAnchorPath: path,
        });
      }
    },
    [imageByPath, onImageClick],
  );

  const handleMapRightClick = useCallback(
    (lat: number, lon: number, screenX: number, screenY: number) => {
      const targetPaths =
        selectedDockPaths.size > 0
          ? Array.from(selectedDockPaths)
          : effectiveSelectedPath
            ? [effectiveSelectedPath]
            : multiSelectedPaths.length > 0
              ? multiSelectedPaths
              : [];

      if (targetPaths.length > 0) {
        setMapContextMenu({
          x: screenX,
          y: screenY,
          lat,
          lon,
          targetPaths,
        });
      }
    },
    [selectedDockPaths, effectiveSelectedPath, multiSelectedPaths],
  );

  const handleToggleSelectAllDock = useCallback(() => {
    isInternalDockSelectionRef.current = true;
    const isAllSelected = unlocatedPhotos.length > 0 && unlocatedPhotos.every((p) => selectedDockPaths.has(p.path));

    if (isAllSelected) {
      setSelectedDockPaths(new Set());
      dockSelectionAnchorRef.current = null;
      useLibraryStore.getState().setLibrary({
        multiSelectedPaths: [],
        libraryActivePath: null,
        selectionAnchorPath: null,
      });
      useEditorStore.getState().setEditor({ selectedImage: null });
    } else {
      const allPaths = unlocatedPhotos.map((p) => p.path);
      setSelectedDockPaths(new Set(allPaths));
      dockSelectionAnchorRef.current = allPaths[0] || null;
      useLibraryStore.getState().setLibrary({
        multiSelectedPaths: allPaths,
        libraryActivePath: allPaths[0] || null,
        selectionAnchorPath: allPaths[0] || null,
      });
      const photo = allPaths[0] ? imageByPath.get(allPaths[0]) : undefined;
      if (photo) {
        useEditorStore.getState().setEditor({ selectedImage: photo as unknown as SelectedImage });
      }
    }
  }, [unlocatedPhotos, selectedDockPaths, imageByPath]);

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setIsDraggingOverMap(false);
        setMapContextMenu(null);
        setRepositioningPhotoPath(null);
        if (selectedDockPaths.size > 0) {
          isInternalDockSelectionRef.current = true;
          setSelectedDockPaths(new Set());
          dockSelectionAnchorRef.current = null;
          useLibraryStore.getState().setLibrary({
            multiSelectedPaths: [],
            libraryActivePath: null,
            selectionAnchorPath: null,
          });
          useEditorStore.getState().setEditor({ selectedImage: null });
        }
        return;
      }

      const isCtrlOrCmd = e.ctrlKey || e.metaKey;
      if (isCtrlOrCmd && (e.key === 'a' || e.key === 'A')) {
        const target = e.target as HTMLElement | null;
        const isInputField =
          target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable);

        if (!isInputField && isDockOpen && unlocatedPhotos.length > 0) {
          e.preventDefault();
          e.stopPropagation();
          handleToggleSelectAllDock();
        }
      }
    };
    window.addEventListener('keydown', handleKeyDown, true);
    return () => window.removeEventListener('keydown', handleKeyDown, true);
  }, [isDockOpen, unlocatedPhotos, selectedDockPaths, handleToggleSelectAllDock]);

  const suppressNextDockClickRef = useRef(false);

  const handlePhotoSelect = useCallback(
    (path: string, e: React.MouseEvent) => {
      if (suppressNextDockClickRef.current) {
        suppressNextDockClickRef.current = false;
        return;
      }
      const isCtrl = e.ctrlKey || e.metaKey;
      const isShift = e.shiftKey;

      isInternalDockSelectionRef.current = true;

      if (isShift) {
        const anchor =
          dockSelectionAnchorRef.current ||
          (effectiveSelectedPath && unlocatedPhotos.some((p) => p.path === effectiveSelectedPath)
            ? effectiveSelectedPath
            : null) ||
          path;
        const anchorIdx = unlocatedPhotos.findIndex((p) => p.path === anchor);
        const currentIdx = unlocatedPhotos.findIndex((p) => p.path === path);

        if (anchorIdx !== -1 && currentIdx !== -1) {
          const start = Math.min(anchorIdx, currentIdx);
          const end = Math.max(anchorIdx, currentIdx);
          const rangePaths = unlocatedPhotos.slice(start, end + 1).map((p) => p.path);
          const base = isCtrl ? Array.from(selectedDockPaths) : [];
          const newSelection = Array.from(new Set([...base, ...rangePaths]));
          setSelectedDockPaths(new Set(newSelection));
          useLibraryStore.getState().setLibrary({
            multiSelectedPaths: newSelection,
            libraryActivePath: path,
            selectionAnchorPath: anchor,
          });
          const photo = imageByPath.get(path);
          if (photo) {
            useEditorStore.getState().setEditor({ selectedImage: photo as unknown as SelectedImage });
          }
          return;
        }
      }

      if (isCtrl) {
        dockSelectionAnchorRef.current = path;
        setSelectedDockPaths((prev) => {
          const base = new Set(prev);
          if (
            base.size === 0 &&
            effectiveSelectedPath &&
            unlocatedPhotos.some((p) => p.path === effectiveSelectedPath)
          ) {
            base.add(effectiveSelectedPath);
          }

          if (base.has(path)) {
            base.delete(path);
          } else {
            base.add(path);
          }

          const nextArr = Array.from(base);
          const newActive = base.has(path) ? path : nextArr[nextArr.length - 1] || null;
          useLibraryStore.getState().setLibrary({
            multiSelectedPaths: nextArr,
            libraryActivePath: newActive,
            selectionAnchorPath: path,
          });
          const photo = newActive ? imageByPath.get(newActive) : null;
          useEditorStore.getState().setEditor({ selectedImage: (photo as unknown as SelectedImage) || null });
          return base;
        });
      } else {
        dockSelectionAnchorRef.current = path;
        setSelectedDockPaths(new Set([path]));
        useLibraryStore.getState().setLibrary({
          multiSelectedPaths: [path],
          libraryActivePath: path,
          selectionAnchorPath: path,
        });
        const photo = imageByPath.get(path);
        if (photo) {
          useEditorStore.getState().setEditor({ selectedImage: photo as unknown as SelectedImage });
        }
      }
    },
    [effectiveSelectedPath, imageByPath, unlocatedPhotos, selectedDockPaths],
  );

  const handlePhotoMouseDown = useCallback(
    (photo: ImageFile, e: React.MouseEvent) => {
      if (e.button !== 0) return;

      const cardEl = e.currentTarget as HTMLElement;
      const startX = e.clientX;
      const startY = e.clientY;
      const isThumbnailMode = showThumbnailCards;
      const grabOffsetX = isThumbnailMode ? 48 : 14;
      const grabOffsetY = isThumbnailMode ? 48 : 18;
      const anchorX = isThumbnailMode ? 48 : 14;
      const anchorY = isThumbnailMode ? 106 : 36;

      let isDragging = false;
      let isOverMap = false;
      let avatarEl: HTMLDivElement | null = null;
      let pathsToDrag: string[] = [];

      const isPointInsideMap = (clientX: number, clientY: number): boolean => {
        const dockEl = unlocatedDockRef.current;
        if (dockEl) {
          const dockRect = dockEl.getBoundingClientRect();
          if (
            dockRect.width > 0 &&
            dockRect.height > 0 &&
            clientX >= dockRect.left &&
            clientX <= dockRect.right &&
            clientY >= dockRect.top &&
            clientY <= dockRect.bottom
          ) {
            return false;
          }
        }
        const mapContainer = mapRef.current?.getContainer();
        if (!mapContainer) return false;
        const rect = mapContainer.getBoundingClientRect();
        return clientX >= rect.left && clientX <= rect.right && clientY >= rect.top && clientY <= rect.bottom;
      };

      const onMouseMove = (moveEv: MouseEvent) => {
        const dx = moveEv.clientX - startX;
        const dy = moveEv.clientY - startY;

        if (!isDragging && Math.hypot(dx, dy) > 4) {
          isDragging = true;
          cardEl.style.opacity = '0.4';

          isInternalDockSelectionRef.current = true;
          pathsToDrag =
            selectedDockPaths.has(photo.path) && selectedDockPaths.size > 1
              ? Array.from(selectedDockPaths)
              : [photo.path];

          if (!selectedDockPaths.has(photo.path)) {
            setSelectedDockPaths(new Set(pathsToDrag));
            dockSelectionAnchorRef.current = photo.path;
          }
          useLibraryStore.getState().setLibrary({
            multiSelectedPaths: pathsToDrag,
            libraryActivePath: photo.path,
            selectionAnchorPath: photo.path,
          });
          useEditorStore.getState().setEditor({ selectedImage: photo as unknown as SelectedImage });

          avatarEl = createPhotoDragAvatar(
            photo.path,
            pathsToDrag.length,
            isThumbnailMode,
            moveEv.clientX - grabOffsetX,
            moveEv.clientY - grabOffsetY,
          );
          document.body.appendChild(avatarEl);
        }

        if (isDragging && avatarEl) {
          avatarEl.style.left = `${moveEv.clientX - grabOffsetX}px`;
          avatarEl.style.top = `${moveEv.clientY - grabOffsetY}px`;

          const overMap = isPointInsideMap(moveEv.clientX, moveEv.clientY);
          if (overMap !== isOverMap) {
            isOverMap = overMap;
            setIsDraggingOverMap(overMap);
          }
        }
      };

      const onMouseUp = (upEv: MouseEvent) => {
        window.removeEventListener('mousemove', onMouseMove, true);
        window.removeEventListener('mouseup', onMouseUp, true);

        cardEl.style.opacity = '';
        if (isOverMap) {
          isOverMap = false;
          setIsDraggingOverMap(false);
        }

        if (avatarEl && avatarEl.parentNode) {
          avatarEl.parentNode.removeChild(avatarEl);
          avatarEl = null;
        }

        if (isDragging) {
          upEv.preventDefault();
          upEv.stopPropagation();
          suppressNextDockClickRef.current = true;
          setTimeout(() => {
            suppressNextDockClickRef.current = false;
          }, 0);

          if (isPointInsideMap(upEv.clientX, upEv.clientY) && mapRef.current && pathsToDrag.length > 0) {
            const container = mapRef.current.getContainer();
            const rect = container.getBoundingClientRect();
            const triangleTipX = upEv.clientX - grabOffsetX + anchorX;
            const triangleTipY = upEv.clientY - grabOffsetY + anchorY;
            const point = L.point(triangleTipX - rect.left, triangleTipY - rect.top);
            const latLng = mapRef.current.containerPointToLatLng(point);

            const lat = latLng.lat;
            const lon = ((((latLng.lng + 180) % 360) + 360) % 360) - 180;

            void applyGpsToPhotos(pathsToDrag, lat, lon);

            useLibraryStore.getState().setLibrary({
              multiSelectedPaths: pathsToDrag,
              libraryActivePath: pathsToDrag[0],
              selectionAnchorPath: pathsToDrag[0],
            });
            const photoObj = imageByPath.get(pathsToDrag[0]);
            if (photoObj) {
              useEditorStore.getState().setEditor({ selectedImage: photoObj as unknown as SelectedImage });
            }
          }
        }
      };

      window.addEventListener('mousemove', onMouseMove, true);
      window.addEventListener('mouseup', onMouseUp, true);
    },
    [selectedDockPaths, showThumbnailCards, applyGpsToPhotos, imageByPath],
  );

  const handleDockHtmlDrop = useCallback(
    (e: React.DragEvent) => {
      e.preventDefault();
      e.stopPropagation();
      setIsDraggingOverMap(false);
      const rawData = e.dataTransfer.getData('application/json') || e.dataTransfer.getData('text/plain');
      if (rawData) {
        try {
          const parsed = JSON.parse(rawData);
          const paths: string[] = Array.isArray(parsed?.paths) ? parsed.paths : [];
          if (paths.length > 0) {
            isInternalDockSelectionRef.current = true;
            setSelectedDockPaths(new Set(paths));
            dockSelectionAnchorRef.current = paths[0];
            useLibraryStore.getState().setLibrary({
              multiSelectedPaths: paths,
              libraryActivePath: paths[0],
              selectionAnchorPath: paths[0],
            });
            const photo = imageByPath.get(paths[0]);
            if (photo) {
              useEditorStore.getState().setEditor({ selectedImage: photo as unknown as SelectedImage });
            }
          }
        } catch (err) {
          console.error('Failed to parse dropped data on dock', err);
        }
      }
    },
    [imageByPath],
  );

  const handleCancelMapDragOverlay = useCallback(() => {
    setIsDraggingOverMap(false);
  }, []);

  const activeLayer = MAP_LAYERS[tileStyle] || MAP_LAYERS.dark;

  const handleFitBounds = useCallback(() => {
    if (!mapRef.current || geotaggedPhotos.length === 0) return;
    try {
      const latLngs = geotaggedPhotos.map((p) => [p.lat, p.lon] as [number, number]);
      const bounds = L.latLngBounds(latLngs);
      if (bounds.isValid()) {
        mapRef.current.fitBounds(bounds, { padding: [50, 50], maxZoom: 16 });
      }
    } catch (e) {
      console.error('Failed to fit bounds', e);
    }
  }, [geotaggedPhotos]);

  const handleZoomIn = useCallback(() => {
    mapRef.current?.zoomIn();
  }, []);

  const handleZoomOut = useCallback(() => {
    mapRef.current?.zoomOut();
  }, []);

  const initialSelectedPhoto = useMemo(() => {
    if (!effectiveSelectedPath) return null;
    return geotaggedPhotos.find((p) => p.path === effectiveSelectedPath) || null;
  }, [effectiveSelectedPath, geotaggedPhotos]);

  const initialCenter: [number, number] = useMemo(() => {
    if (initialSelectedPhoto) {
      return [initialSelectedPhoto.lat, initialSelectedPhoto.lon];
    }
    if (geotaggedPhotos.length > 0) {
      return [geotaggedPhotos[0].lat, geotaggedPhotos[0].lon];
    }
    return [20, 0];
  }, [initialSelectedPhoto, geotaggedPhotos]);

  const initialZoom: number = initialSelectedPhoto ? 16 : geotaggedPhotos.length > 0 ? 5 : 2;

  const prevEffectiveSelectedPathRef = useRef<string | null>(null);
  useEffect(() => {
    if (isInternalDockSelectionRef.current) {
      isInternalDockSelectionRef.current = false;
      prevEffectiveSelectedPathRef.current = effectiveSelectedPath;
      return;
    }
    if (!effectiveSelectedPath) return;
    if (prevEffectiveSelectedPathRef.current === effectiveSelectedPath) return;
    prevEffectiveSelectedPathRef.current = effectiveSelectedPath;

    const isUnlocated = unlocatedPhotos.some((p) => p.path === effectiveSelectedPath);
    if (isUnlocated) {
      setIsDockOpen(true);
      setSelectedDockPaths((prev) => {
        if (prev.has(effectiveSelectedPath)) {
          return prev;
        }
        return new Set([effectiveSelectedPath]);
      });
      if (!dockSelectionAnchorRef.current) {
        dockSelectionAnchorRef.current = effectiveSelectedPath;
      }
    }
  }, [effectiveSelectedPath, unlocatedPhotos]);

  return (
    <div className="relative flex w-full h-full bg-bg-primary overflow-hidden select-none">
      {isResizingState && <div className="fixed inset-0 z-[9999] cursor-col-resize select-none" />}
      <div
        className="flex-1 h-full relative"
        onDragOver={(e) => {
          e.preventDefault();
          e.dataTransfer.dropEffect = 'copy';
          if (!isDraggingOverMap) setIsDraggingOverMap(true);
        }}
        onDragLeave={(e) => {
          const related = e.relatedTarget as Node | null;
          if (!related || !e.currentTarget.contains(related)) {
            setIsDraggingOverMap(false);
          }
        }}
        onDrop={handleMapDrop}
      >
        <div className="absolute top-4 left-4 z-[1000] flex items-center gap-2 bg-surface/90 border border-border-color/30 backdrop-blur-md px-3 py-1.5 rounded-lg shadow-lg">
          <MapPin className="w-4 h-4 text-accent shrink-0" />
          <span className="text-xs font-medium text-text-primary">
            {t('library.map.badge', {
              count: geotaggedCount,
              total: totalPhotos,
              defaultValue: `${geotaggedCount} / ${totalPhotos} with GPS coordinates`,
            })}
          </span>
        </div>

        {isDraggingOverMap && (
          <div className="absolute inset-0 z-[1100] pointer-events-none border-2 border-accent border-dashed">
            <div className="absolute top-4 left-1/2 -translate-x-1/2 bg-surface/95 border border-accent text-text-primary px-4 py-2 rounded-xl shadow-2xl flex items-center gap-2 animate-in fade-in zoom-in-95 duration-150">
              <MapPin className="w-4 h-4 text-accent animate-bounce" />
              <span className="text-xs font-semibold">
                {t('library.map.dropToGeotag', { defaultValue: 'Drop onto map to geotag' })}
              </span>
            </div>
          </div>
        )}

        {repositioningPhotoPath && (
          <div className="absolute top-4 left-1/2 -translate-x-1/2 z-[1200] flex items-center gap-3 bg-surface/95 border-2 border-accent text-text-primary px-5 py-2.5 rounded-xl shadow-2xl backdrop-blur-md animate-in fade-in zoom-in-95 duration-150">
            <MapPin className="w-5 h-5 text-accent animate-bounce" />
            <div className="flex flex-col">
              <span className="text-xs font-bold text-accent">
                {t('library.map.repositioningModeTitle', {
                  defaultValue: 'Click on the map to place photo',
                })}
              </span>
              <span className="text-[11px] text-text-secondary">
                {repositioningPhotoPath.split(/[\\/]/).pop()} •{' '}
                {t('library.map.pressEscToCancel', { defaultValue: 'Press ESC to cancel' })}
              </span>
            </div>
            <button
              onClick={() => setRepositioningPhotoPath(null)}
              className="ml-2 text-xs px-2.5 py-1 bg-border-color/40 hover:bg-border-color/70 rounded text-text-primary transition font-medium"
            >
              {t('common.cancel', { defaultValue: 'Cancel' })}
            </button>
          </div>
        )}

        {geotaggedCount === 0 && totalPhotos > 0 && !isDockOpen && (
          <div className="absolute inset-0 z-[999] pointer-events-none flex items-center justify-center">
            <div className="bg-surface/95 border border-border-color/40 backdrop-blur-md p-6 rounded-xl shadow-2xl text-center max-w-sm pointer-events-auto">
              <MapPin className="w-8 h-8 text-text-secondary mx-auto mb-2 opacity-60" />
              <p className="text-sm font-semibold text-text-primary mb-1">
                {t('library.map.noGpsTitle', { defaultValue: 'No GPS coordinates' })}
              </p>
              <p className="text-xs text-text-secondary mb-3">
                {t('library.map.noGpsDesc', {
                  defaultValue: 'None of the photos in this folder contain geographic information in EXIF metadata.',
                })}
              </p>
              <button
                onClick={() => setIsDockOpen(true)}
                className="px-3.5 py-1.5 rounded-lg bg-accent text-button-text text-xs font-semibold shadow hover:opacity-90 transition"
              >
                {t('library.map.openDockToGeotag', { defaultValue: 'Open panel to place them' })}
              </button>
            </div>
          </div>
        )}

        <MapContainer
          center={initialCenter}
          zoom={initialZoom}
          className="w-full h-full"
          ref={mapRef}
          zoomControl={false}
          attributionControl={true}
        >
          <TileLayer
            key={activeLayer.id}
            attribution={activeLayer.attribution}
            url={activeLayer.url}
            className={activeLayer.className}
            maxZoom={activeLayer.maxZoom}
          />

          <PhotoClusterLayer
            photos={geotaggedPhotos}
            selectedPath={effectiveSelectedPath}
            multiSelectedPaths={multiSelectedPaths}
            currentFolderPath={currentFolderPath}
            onSelectPhoto={handleMapPhotoSelect}
            onDoubleClickPhoto={onImageDoubleClick}
            onContextMenuPhoto={onContextMenu}
            onMovePhoto={handleMovePhoto}
            onUnlocatePhoto={handleUnlocatePhoto}
            unlocatedDockRef={unlocatedDockRef}
            onDraggingOverUnlocatedDockChange={setIsDraggingOverUnlocatedDock}
            onMapContextMenu={handleMapRightClick}
            showThumbnailCards={showThumbnailCards}
            onRequestThumbnails={onRequestThumbnails}
            repositioningPath={repositioningPhotoPath}
            onRepositionSelect={handleRepositionSelect}
          />
        </MapContainer>

        <MapControls
          onFitBounds={handleFitBounds}
          onZoomIn={handleZoomIn}
          onZoomOut={handleZoomOut}
          tileStyle={tileStyle}
          onTileStyleChange={handleTileStyleChange}
          showThumbnailCards={showThumbnailCards}
          onToggleThumbnailCards={handleToggleThumbnailCards}
          isDockOpen={isDockOpen}
          onToggleDock={handleToggleDock}
          unlocatedCount={unlocatedPhotos.length}
          canUndo={canUndo}
          onUndo={handleUndoGps}
        />
      </div>

      <UnlocatedDock
        dockRef={unlocatedDockRef}
        dockListContainerRef={dockListContainerRef}
        isDockOpen={isDockOpen}
        dockWidth={dockWidth}
        dockListHeight={dockListHeight}
        isResizingState={isResizingState}
        isDraggingOverMap={isDraggingOverMap}
        isDraggingOverUnlocatedDock={isDraggingOverUnlocatedDock}
        unlocatedPhotos={unlocatedPhotos}
        selectedDockPaths={selectedDockPaths}
        exifByPath={exifByPath}
        onStartResizing={startResizing}
        onCloseDock={handleCloseDock}
        onToggleSelectAll={handleToggleSelectAllDock}
        onPhotoSelect={handlePhotoSelect}
        onImageDoubleClick={onImageDoubleClick}
        onContextMenu={onContextMenu}
        onPhotoMouseDown={handlePhotoMouseDown}
        onQueueThumbnailRequest={queueThumbnailRequest}
        onCancelMapDragOverlay={handleCancelMapDragOverlay}
        onHtmlDrop={handleDockHtmlDrop}
      />

      {mapContextMenu && (
        <div
          style={{ top: mapContextMenu.y, left: mapContextMenu.x }}
          className="fixed z-[2000] bg-surface/95 border border-border-color/40 rounded-xl shadow-2xl p-1.5 backdrop-blur-md flex flex-col min-w-48 text-xs text-text-primary animate-in fade-in zoom-in-95 duration-100"
          onClick={(e) => e.stopPropagation()}
        >
          <div className="px-2.5 py-1 text-[11px] text-text-secondary border-b border-border-color/20 mb-1 flex items-center gap-1 font-medium">
            <MapPin className="w-3.5 h-3.5 text-accent" />
            <span>{`${mapContextMenu.lat.toFixed(5)}°, ${mapContextMenu.lon.toFixed(5)}°`}</span>
          </div>
          {(() => {
            const areTargetsGeotagged = mapContextMenu.targetPaths.some((p) => {
              const img = imageByPath.get(p);
              return Boolean(getImageGps(img, exifByPath?.[p]));
            });

            return (
              <button
                onClick={() => {
                  applyGpsToPhotos(mapContextMenu.targetPaths, mapContextMenu.lat, mapContextMenu.lon);
                  setMapContextMenu(null);
                }}
                className="flex items-center gap-2 px-2.5 py-2 rounded-lg text-left hover:bg-accent/20 hover:text-accent transition font-medium"
              >
                <MapPin className="w-4 h-4 text-accent" />
                <span>
                  {areTargetsGeotagged
                    ? t('library.map.repositionSelectedHere', {
                        count: mapContextMenu.targetPaths.length,
                        defaultValue: `Reposition ${mapContextMenu.targetPaths.length} photo(s) here`,
                      })
                    : t('library.map.geotagSelectedHere', {
                        count: mapContextMenu.targetPaths.length,
                        defaultValue: `Place ${mapContextMenu.targetPaths.length} photo(s) here`,
                      })}
                </span>
              </button>
            );
          })()}
        </div>
      )}
    </div>
  );
}
