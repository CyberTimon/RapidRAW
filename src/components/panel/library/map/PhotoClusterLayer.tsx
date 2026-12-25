import React, { useEffect, useRef, useState, useMemo, useCallback } from 'react';
import { useMap } from 'react-leaflet';
import debounce from 'lodash.debounce';
import L from '../../../../utils/leaflet-setup';
import 'leaflet.markercluster';
import { useProcessStore } from '../../../../store/useProcessStore';
import { useLibraryStore } from '../../../../store/useLibraryStore';
import { useEditorStore } from '../../../../store/useEditorStore';
import { SelectedImage } from '../../../../types/editor';
import {
  MapPhotoItem,
  getBestThumbnail,
  createCustomPin,
  createThumbnailLoadingPin,
  createPhotoThumbnailPin,
  createClusterThumbnailPin,
  createClusterLoadingPin,
  createCompactClusterPin,
  createPhotoDragAvatar,
} from './mapPins';

type PhotoMarker = L.Marker & { photoPath?: string; _icon?: HTMLElement };
type PhotoMarkerCluster = L.MarkerCluster & {
  _activePhotoIndex?: number;
  _leaflet_id?: number;
  _icon?: HTMLElement;
};
type ClusterClickEvent = L.LeafletEvent & {
  layer?: PhotoMarkerCluster;
  originalEvent?: MouseEvent;
};

export interface PhotoClusterLayerProps {
  photos: MapPhotoItem[];
  selectedPath: string | null;
  multiSelectedPaths: string[];
  currentFolderPath?: string | null;
  onSelectPhoto: (path: string, event: MouseEvent) => void;
  onDoubleClickPhoto: (path: string) => void;
  onContextMenuPhoto: (event: MouseEvent, path: string) => void;
  onMovePhoto?: (paths: string[] | string, lat: number, lon: number) => void;
  onUnlocatePhoto?: (paths: string[]) => void;
  unlocatedDockRef?: React.RefObject<HTMLDivElement | null>;
  onDraggingOverUnlocatedDockChange?: (isOver: boolean) => void;
  onMapContextMenu?: (lat: number, lon: number, screenX: number, screenY: number) => void;
  showThumbnailCards: boolean;
  onRequestThumbnails?: (paths: string[]) => void;
  repositioningPath?: string | null;
  onRepositionSelect?: (lat: number, lon: number) => void;
}

export const PhotoClusterLayer: React.FC<PhotoClusterLayerProps> = React.memo(
  ({
    photos,
    selectedPath,
    multiSelectedPaths,
    currentFolderPath,
    onSelectPhoto,
    onDoubleClickPhoto,
    onContextMenuPhoto,
    onMovePhoto,
    onUnlocatePhoto,
    unlocatedDockRef,
    onDraggingOverUnlocatedDockChange,
    onMapContextMenu,
    showThumbnailCards,
    onRequestThumbnails,
    repositioningPath,
    onRepositionSelect,
  }) => {
    const map = useMap();
    const [cluster, setCluster] = useState<L.MarkerClusterGroup | null>(null);
    const markersMapRef = useRef<Map<string, L.Marker>>(new Map());
    const clustersMapRef = useRef<Map<number, L.MarkerCluster>>(new Map());
    const isWheelSelectingRef = useRef<boolean>(false);
    const hasInitialFitRef = useRef<boolean>(false);
    const prevSelectedPathsRef = useRef<Set<string>>(new Set(multiSelectedPaths || []));
    const hasZoomedToInitialRef = useRef<boolean>(false);
    const ignoreNextClusterClickRef = useRef<boolean>(false);
    const prevThumbnailsMapRef = useRef<Map<string, string>>(new Map());
    const thumbnails = useProcessStore((s) => s.thumbnails);
    const mediumThumbnails = useProcessStore((s) => s.mediumThumbnails);

    // O(1) lookup map from path -> MapPhotoItem
    const photosByPath = useMemo(() => {
      const m = new Map<string, MapPhotoItem>();
      for (const p of photos) {
        m.set(p.path, p);
      }
      return m;
    }, [photos]);

    const photosByPathRef = useRef<Map<string, MapPhotoItem>>(photosByPath);
    useEffect(() => {
      photosByPathRef.current = photosByPath;
    }, [photosByPath]);

    const selectedPathsSet = useMemo(() => new Set(multiSelectedPaths || []), [multiSelectedPaths]);
    const selectedPathsSetRef = useRef<Set<string>>(selectedPathsSet);
    useEffect(() => {
      selectedPathsSetRef.current = selectedPathsSet;
    }, [selectedPathsSet]);

    const multiSelectedPathsRef = useRef<string[]>(multiSelectedPaths || []);
    useEffect(() => {
      multiSelectedPathsRef.current = multiSelectedPaths || [];
    }, [multiSelectedPaths]);

    const prevElevatedMarkerRef = useRef<L.Marker | null>(null);
    const elevateMarker = useCallback((targetMarker: L.Marker | null) => {
      if (prevElevatedMarkerRef.current && prevElevatedMarkerRef.current !== targetMarker) {
        try {
          const prevMarker = prevElevatedMarkerRef.current as PhotoMarker;
          if (typeof prevMarker.setZIndexOffset === 'function') {
            prevMarker.setZIndexOffset(0);
          }
          const prevEl = prevMarker.getElement ? prevMarker.getElement() : prevMarker._icon;
          if (prevEl) {
            prevEl.style.zIndex = '';
            prevEl.classList.remove('elevated-map-marker');
          }
        } catch (err) {
          console.debug(err);
        }
      }
      prevElevatedMarkerRef.current = targetMarker;
      if (targetMarker) {
        try {
          const nextMarker = targetMarker as PhotoMarker;
          if (typeof nextMarker.setZIndexOffset === 'function') {
            nextMarker.setZIndexOffset(100000);
          }
          const el = nextMarker.getElement ? nextMarker.getElement() : nextMarker._icon;
          if (el) {
            el.style.zIndex = '100000';
            el.classList.add('elevated-map-marker');
          }
        } catch (err) {
          console.debug(err);
        }
      }
    }, []);

    const photosRef = useRef(photos);
    useEffect(() => {
      photosRef.current = photos;
    }, [photos]);

    const pendingRefreshMarkersRef = useRef<L.Marker[]>([]);
    const refreshRafRef = useRef<number | null>(null);

    const selectedPathRef = useRef<string | null>(selectedPath);
    useEffect(() => {
      selectedPathRef.current = selectedPath;
    }, [selectedPath]);

    const onRequestThumbnailsRef = useRef(onRequestThumbnails);
    useEffect(() => {
      onRequestThumbnailsRef.current = onRequestThumbnails;
    }, [onRequestThumbnails]);

    const onSelectPhotoRef = useRef(onSelectPhoto);
    useEffect(() => {
      onSelectPhotoRef.current = onSelectPhoto;
    }, [onSelectPhoto]);

    const onDoubleClickPhotoRef = useRef(onDoubleClickPhoto);
    useEffect(() => {
      onDoubleClickPhotoRef.current = onDoubleClickPhoto;
    }, [onDoubleClickPhoto]);

    const showThumbnailCardsRef = useRef<boolean>(showThumbnailCards);
    useEffect(() => {
      showThumbnailCardsRef.current = showThumbnailCards;
    }, [showThumbnailCards]);

    useEffect(() => {
      hasInitialFitRef.current = false;
      hasZoomedToInitialRef.current = false;
      prevThumbnailsMapRef.current.clear();
    }, [currentFolderPath]);

    const onMovePhotoRef = useRef(onMovePhoto);
    useEffect(() => {
      onMovePhotoRef.current = onMovePhoto;
    }, [onMovePhoto]);

    const onUnlocatePhotoRef = useRef(onUnlocatePhoto);
    useEffect(() => {
      onUnlocatePhotoRef.current = onUnlocatePhoto;
    }, [onUnlocatePhoto]);

    const onDraggingOverUnlocatedDockChangeRef = useRef(onDraggingOverUnlocatedDockChange);
    useEffect(() => {
      onDraggingOverUnlocatedDockChangeRef.current = onDraggingOverUnlocatedDockChange;
    }, [onDraggingOverUnlocatedDockChange]);

    const onRepositionSelectRef = useRef(onRepositionSelect);
    useEffect(() => {
      onRepositionSelectRef.current = onRepositionSelect;
    }, [onRepositionSelect]);

    const repositioningPathRef = useRef(repositioningPath);
    useEffect(() => {
      repositioningPathRef.current = repositioningPath;
    }, [repositioningPath]);

    const onContextMenuPhotoRef = useRef(onContextMenuPhoto);
    useEffect(() => {
      onContextMenuPhotoRef.current = onContextMenuPhoto;
    }, [onContextMenuPhoto]);

    const onMapContextMenuRef = useRef(onMapContextMenu);
    useEffect(() => {
      onMapContextMenuRef.current = onMapContextMenu;
    }, [onMapContextMenu]);

    useEffect(() => {
      const container = map.getContainer();
      if (repositioningPath) {
        container.style.cursor = 'crosshair';
      } else {
        container.style.cursor = '';
      }
      return () => {
        container.style.cursor = '';
      };
    }, [map, repositioningPath]);

    useEffect(() => {
      const container = map.getContainer();

      const getPinTargetPhotoPath = (pinEl: HTMLElement): string | null => {
        const pinType = pinEl.getAttribute('data-map-pin');
        if (pinType === 'photo') {
          const raw = pinEl.getAttribute('data-photo-path');
          return raw ? decodeURIComponent(raw) : null;
        }
        if (pinType === 'cluster') {
          const clusterIdStr = pinEl.getAttribute('data-cluster-id');
          const clusterId = clusterIdStr ? Number(clusterIdStr) : null;
          const clusterMarker = clusterId !== null ? clustersMapRef.current.get(clusterId) : null;
          if (clusterMarker) {
            const childMarkers = clusterMarker.getAllChildMarkers();
            const childPhotos = childMarkers
              .map((m) => (m as PhotoMarker).photoPath)
              .filter((p): p is string => Boolean(p));
            let activeIdx = (clusterMarker as PhotoMarkerCluster)._activePhotoIndex ?? 0;
            if (activeIdx < 0 || activeIdx >= childPhotos.length) activeIdx = 0;
            return childPhotos[activeIdx] || childPhotos[0] || null;
          }
        }
        return null;
      };

      const handleWheel = (e: WheelEvent) => {
        const target = e.target as HTMLElement | null;
        const clusterEl = target?.closest('[data-map-pin="cluster"]') as HTMLElement | null;
        if (!clusterEl) return;

        const clusterIdStr = clusterEl.getAttribute('data-cluster-id');
        if (!clusterIdStr) return;

        const clusterId = Number(clusterIdStr);
        const clusterMarker = clustersMapRef.current.get(clusterId);
        if (!clusterMarker) return;

        const childMarkers = clusterMarker.getAllChildMarkers();
        if (!childMarkers || childMarkers.length <= 1) return;

        const childPhotos: string[] = childMarkers
          .map((m) => (m as PhotoMarker).photoPath)
          .filter((p): p is string => Boolean(p));
        if (childPhotos.length <= 1) return;

        e.preventDefault();
        e.stopPropagation();

        elevateMarker(clusterMarker);

        let currentIdx = (clusterMarker as PhotoMarkerCluster)._activePhotoIndex ?? -1;
        if (currentIdx === -1 && selectedPathRef.current) {
          currentIdx = childPhotos.indexOf(selectedPathRef.current);
        }
        if (currentIdx === -1) {
          currentIdx = 0;
        }

        const direction = e.deltaY < 0 ? 1 : -1;
        const nextIdx = (currentIdx + direction + childPhotos.length) % childPhotos.length;
        (clusterMarker as PhotoMarkerCluster)._activePhotoIndex = nextIdx;
        const nextPath = childPhotos[nextIdx];

        if (onRequestThumbnailsRef.current) {
          onRequestThumbnailsRef.current([nextPath]);
        }

        const imgEl = clusterEl.querySelector('img');
        const thumb = getBestThumbnail(nextPath);
        if (imgEl) {
          imgEl.src = thumb || '';
        }
        const badgeEl = clusterEl.querySelector('[data-cluster-badge]');
        if (badgeEl) {
          badgeEl.textContent = `${nextIdx + 1}/${childPhotos.length}`;
        }

        isWheelSelectingRef.current = true;
        useLibraryStore.getState().setLibrary({
          multiSelectedPaths: [nextPath],
          libraryActivePath: nextPath,
          selectionAnchorPath: nextPath,
        });
        const photoObj = photosByPathRef.current.get(nextPath)?.image;
        if (photoObj) {
          useEditorStore.getState().setEditor({ selectedImage: photoObj as unknown as SelectedImage });
        }
        onSelectPhotoRef.current(nextPath, new MouseEvent('click'));
        setTimeout(() => {
          isWheelSelectingRef.current = false;
        }, 150);
      };

      const handlePinMouseDown = (e: MouseEvent) => {
        if (e.button !== 0 || e.altKey) return;

        const target = e.target as HTMLElement | null;
        const pinEl = target?.closest('[data-map-pin]') as HTMLElement | null;
        if (!pinEl) return;

        const pinType = pinEl.getAttribute('data-map-pin');

        map.dragging.disable();

        const stackCard = target?.closest('[data-stack-card]') as HTMLElement | null;
        if (pinType === 'cluster' && stackCard) {
          e.preventDefault();
          e.stopPropagation();
          ignoreNextClusterClickRef.current = true;

          const clusterIdStr = pinEl.getAttribute('data-cluster-id');
          const clusterId = clusterIdStr ? Number(clusterIdStr) : null;
          const clusterMarker = clusterId !== null ? clustersMapRef.current.get(clusterId) : null;
          if (clusterMarker) {
            const childMarkers = clusterMarker.getAllChildMarkers();
            const childPhotos: string[] = childMarkers
              .map((m) => (m as PhotoMarker).photoPath)
              .filter((p): p is string => Boolean(p));

            if (childPhotos.length > 1) {
              const stackNum = Number(stackCard.getAttribute('data-stack-card') || '1');
              const currentIdx = (clusterMarker as PhotoMarkerCluster)._activePhotoIndex ?? 0;
              const nextIdx = (currentIdx + stackNum) % childPhotos.length;
              (clusterMarker as PhotoMarkerCluster)._activePhotoIndex = nextIdx;
              const nextPath = childPhotos[nextIdx];

              if (onRequestThumbnailsRef.current) {
                onRequestThumbnailsRef.current([nextPath]);
              }

              const imgEl = pinEl.querySelector('img');
              const thumb = getBestThumbnail(nextPath);
              if (imgEl) {
                imgEl.src = thumb || '';
              }
              const badgeEl = pinEl.querySelector('[data-cluster-badge]');
              if (badgeEl) {
                badgeEl.textContent = `${nextIdx + 1}/${childPhotos.length}`;
              }

              useLibraryStore.getState().setLibrary({
                multiSelectedPaths: [nextPath],
                libraryActivePath: nextPath,
                selectionAnchorPath: nextPath,
              });
              const photoObj = photosByPathRef.current.get(nextPath)?.image;
              if (photoObj) {
                useEditorStore.getState().setEditor({ selectedImage: photoObj as unknown as SelectedImage });
              }
              onSelectPhotoRef.current(nextPath, new MouseEvent('click'));
            }
          }

          const onStackMouseUp = () => {
            window.removeEventListener('mouseup', onStackMouseUp, true);
            map.dragging.enable();
          };
          window.addEventListener('mouseup', onStackMouseUp, true);
          return;
        }

        const targetPhotoPath = getPinTargetPhotoPath(pinEl);
        if (!targetPhotoPath) {
          map.dragging.enable();
          return;
        }

        const photoToDrag = targetPhotoPath;
        const isPhotoSelected = selectedPathsSetRef.current.has(photoToDrag);
        const currentMulti = multiSelectedPathsRef.current;
        const pathsToMove = isPhotoSelected && currentMulti.length > 1 ? currentMulti : [photoToDrag];

        const cardEl = (pinEl.querySelector('[data-front-card="true"]') ||
          pinEl.firstElementChild) as HTMLElement | null;
        const cardRect = cardEl ? cardEl.getBoundingClientRect() : pinEl.getBoundingClientRect();
        const grabOffsetX = e.clientX - cardRect.left;
        const grabOffsetY = e.clientY - cardRect.top;

        const isThumbnailMode = showThumbnailCardsRef.current;
        const anchorX = isThumbnailMode ? 48 : 14;
        const anchorY = isThumbnailMode ? 106 : 36;

        const startX = e.clientX;
        const startY = e.clientY;
        let isDragging = false;
        let isOverUnlocatedDock = false;
        let avatarEl: HTMLDivElement | null = null;

        const isPointOverUnlocatedDock = (clientX: number, clientY: number): boolean => {
          const dockEl = unlocatedDockRef?.current;
          if (!dockEl) return false;
          const dockRect = dockEl.getBoundingClientRect();
          if (dockRect.width <= 0 || dockRect.height <= 0) return false;
          return (
            clientX >= dockRect.left &&
            clientX <= dockRect.right &&
            clientY >= dockRect.top &&
            clientY <= dockRect.bottom
          );
        };

        const onMouseMove = (moveEv: MouseEvent) => {
          const dx = moveEv.clientX - startX;
          const dy = moveEv.clientY - startY;
          if (!isDragging && Math.hypot(dx, dy) > 4) {
            isDragging = true;
            pinEl.style.opacity = '0.4';

            avatarEl = createPhotoDragAvatar(
              photoToDrag,
              pathsToMove.length,
              isThumbnailMode,
              moveEv.clientX - grabOffsetX,
              moveEv.clientY - grabOffsetY,
            );
            document.body.appendChild(avatarEl);
          }

          if (isDragging && avatarEl) {
            avatarEl.style.left = `${moveEv.clientX - grabOffsetX}px`;
            avatarEl.style.top = `${moveEv.clientY - grabOffsetY}px`;
            const overDock = isPointOverUnlocatedDock(moveEv.clientX, moveEv.clientY);
            if (overDock !== isOverUnlocatedDock) {
              isOverUnlocatedDock = overDock;
              onDraggingOverUnlocatedDockChangeRef.current?.(overDock);
            }
          }
        };

        const onMouseUp = (upEv: MouseEvent) => {
          window.removeEventListener('mousemove', onMouseMove, true);
          window.removeEventListener('mouseup', onMouseUp, true);

          map.dragging.enable();
          pinEl.style.opacity = '1';

          if (isOverUnlocatedDock) {
            isOverUnlocatedDock = false;
            onDraggingOverUnlocatedDockChangeRef.current?.(false);
          }

          if (avatarEl && avatarEl.parentNode) {
            avatarEl.parentNode.removeChild(avatarEl);
            avatarEl = null;
          }

          if (isDragging) {
            upEv.preventDefault();
            upEv.stopPropagation();
            ignoreNextClusterClickRef.current = true;

            if (isPointOverUnlocatedDock(upEv.clientX, upEv.clientY)) {
              if (onUnlocatePhotoRef.current) {
                onUnlocatePhotoRef.current(pathsToMove);
              }
              return;
            }

            const mapContainer = map.getContainer();
            const rect = mapContainer.getBoundingClientRect();
            const isInsideMap =
              upEv.clientX >= rect.left &&
              upEv.clientX <= rect.right &&
              upEv.clientY >= rect.top &&
              upEv.clientY <= rect.bottom;

            if (!isInsideMap) {
              return;
            }

            const avatarLeft = upEv.clientX - grabOffsetX;
            const avatarTop = upEv.clientY - grabOffsetY;
            const triangleTipX = avatarLeft + anchorX;
            const triangleTipY = avatarTop + anchorY;

            const pt = L.point(triangleTipX - rect.left, triangleTipY - rect.top);
            const dropLatLng = map.containerPointToLatLng(pt);
            const lat = dropLatLng.lat;
            const lon = ((((dropLatLng.lng + 180) % 360) + 360) % 360) - 180;

            useLibraryStore.getState().setLibrary({
              multiSelectedPaths: pathsToMove,
              libraryActivePath: photoToDrag,
              selectionAnchorPath: photoToDrag,
            });
            const photoObj = photosByPathRef.current.get(photoToDrag)?.image;
            if (photoObj) {
              useEditorStore.getState().setEditor({ selectedImage: photoObj as unknown as SelectedImage });
            }

            if (onMovePhotoRef.current) {
              onMovePhotoRef.current(pathsToMove, lat, lon);
            }
          } else {
            onSelectPhotoRef.current(photoToDrag, upEv);
          }
        };

        window.addEventListener('mousemove', onMouseMove, true);
        window.addEventListener('mouseup', onMouseUp, true);
      };

      const handlePinDblClick = (e: MouseEvent) => {
        const target = e.target as HTMLElement | null;
        const pinEl = target?.closest('[data-map-pin]') as HTMLElement | null;
        if (!pinEl) return;

        e.preventDefault();
        e.stopPropagation();

        const targetPhotoPath = getPinTargetPhotoPath(pinEl);
        if (targetPhotoPath && onDoubleClickPhotoRef.current) {
          onDoubleClickPhotoRef.current(targetPhotoPath);
        }
      };

      const handlePinContextMenu = (e: MouseEvent) => {
        const target = e.target as HTMLElement | null;
        const pinEl = target?.closest('[data-map-pin]') as HTMLElement | null;
        if (!pinEl) return;

        e.preventDefault();
        e.stopPropagation();

        const targetPhotoPath = getPinTargetPhotoPath(pinEl);
        if (targetPhotoPath && onContextMenuPhotoRef.current) {
          onContextMenuPhotoRef.current(e, targetPhotoPath);
        }
      };

      container.addEventListener('wheel', handleWheel, { passive: false, capture: true });
      container.addEventListener('mousedown', handlePinMouseDown, { capture: true });
      container.addEventListener('dblclick', handlePinDblClick, { capture: true });
      container.addEventListener('contextmenu', handlePinContextMenu, { capture: true });
      return () => {
        container.removeEventListener('wheel', handleWheel, { capture: true });
        container.removeEventListener('mousedown', handlePinMouseDown, { capture: true });
        container.removeEventListener('dblclick', handlePinDblClick, { capture: true });
        container.removeEventListener('contextmenu', handlePinContextMenu, { capture: true });
      };
    }, [map, elevateMarker, unlocatedDockRef]);

    useEffect(() => {
      const handleContextMenu = (e: L.LeafletMouseEvent) => {
        if (onMapContextMenuRef.current) {
          onMapContextMenuRef.current(
            e.latlng.lat,
            ((((e.latlng.lng + 180) % 360) + 360) % 360) - 180,
            e.originalEvent.clientX,
            e.originalEvent.clientY,
          );
        }
      };

      const handleMapClick = (e: L.LeafletMouseEvent) => {
        if (repositioningPathRef.current && onRepositionSelectRef.current) {
          onRepositionSelectRef.current(e.latlng.lat, ((((e.latlng.lng + 180) % 360) + 360) % 360) - 180);
        }
      };

      map.on('contextmenu', handleContextMenu);
      map.on('click', handleMapClick);
      return () => {
        map.off('contextmenu', handleContextMenu);
        map.off('click', handleMapClick);
      };
    }, [map]);

    useEffect(() => {
      const clusterGroup = L.markerClusterGroup({
        chunkedLoading: false,
        maxClusterRadius: 50,
        spiderfyOnMaxZoom: false,
        showCoverageOnHover: false,
        zoomToBoundsOnClick: false,
        animate: false,
        animateAddingMarkers: false,
        disableClusteringAtZoom: 18,
        iconCreateFunction: (c: L.MarkerCluster) => {
          const clusterItem = c as PhotoMarkerCluster;
          const count = c.getChildCount();
          const clusterId = clusterItem._leaflet_id ?? 0;
          clustersMapRef.current.set(clusterId, c);

          const childMarkers = c.getAllChildMarkers();
          const childPaths = childMarkers
            .map((m) => (m as PhotoMarker).photoPath)
            .filter((p): p is string => Boolean(p));

          let activeIdx = clusterItem._activePhotoIndex;
          if (activeIdx === undefined || activeIdx >= childPaths.length || activeIdx < 0) {
            let foundIdx = -1;
            if (selectedPathRef.current) {
              foundIdx = childPaths.indexOf(selectedPathRef.current);
            }
            if (foundIdx === -1) {
              foundIdx = childPaths.findIndex((p) => selectedPathsSetRef.current.has(p));
            }
            activeIdx = foundIdx !== -1 ? foundIdx : 0;
            clusterItem._activePhotoIndex = activeIdx;
          }

          const activePath = childPaths[activeIdx] || childPaths[0];

          if (!showThumbnailCardsRef.current) {
            return createCompactClusterPin(count, clusterId);
          }

          let cachedThumbUrl: string | null = (activePath && getBestThumbnail(activePath)) || null;
          if (!cachedThumbUrl) {
            for (let i = 0; i < childPaths.length; i++) {
              const p = childPaths[i];
              const found = p && getBestThumbnail(p);
              if (found) {
                cachedThumbUrl = found;
                break;
              }
            }
          }

          const isSelected = childPaths.some((p) => selectedPathsSetRef.current.has(p));

          if (cachedThumbUrl) {
            return createClusterThumbnailPin(cachedThumbUrl, count, clusterId, activeIdx, isSelected);
          }

          return createClusterLoadingPin(count, clusterId, activeIdx, isSelected);
        },
      });

      const handleClusterClick = (e: L.LeafletEvent) => {
        if (ignoreNextClusterClickRef.current) {
          ignoreNextClusterClickRef.current = false;
          return;
        }
        const clickEvent = e as ClusterClickEvent;
        const clusterMarker = clickEvent.layer;
        if (!clusterMarker) return;

        elevateMarker(clusterMarker);

        const childMarkers = clusterMarker.getAllChildMarkers() as L.Marker[];
        const childPaths = childMarkers
          .map((m: L.Marker) => (m as PhotoMarker).photoPath)
          .filter((p: string | undefined): p is string => Boolean(p));
        if (childPaths.length === 0) return;

        let activeIdx = (clusterMarker as PhotoMarkerCluster)._activePhotoIndex ?? 0;
        if (activeIdx < 0 || activeIdx >= childPaths.length) activeIdx = 0;
        const activePath = childPaths[activeIdx] || childPaths[0];

        const photoObj = photosByPathRef.current.get(activePath)?.image;
        if (photoObj) {
          useEditorStore.getState().setEditor({ selectedImage: photoObj as unknown as SelectedImage });
        }

        onSelectPhotoRef.current(activePath, clickEvent.originalEvent || new MouseEvent('click'));
      };

      clusterGroup.on('clusterclick', handleClusterClick);

      map.addLayer(clusterGroup);
      setCluster(clusterGroup);

      return () => {
        if (refreshRafRef.current !== null) {
          cancelAnimationFrame(refreshRafRef.current);
          refreshRafRef.current = null;
        }
        clusterGroup.off('clusterclick', handleClusterClick);
        clusterGroup.clearLayers();
        map.removeLayer(clusterGroup);
        clustersMapRef.current.clear();
        markersMapRef.current.clear();
        setCluster(null);
      };
    }, [map, elevateMarker]);

    const requestVisibleThumbnails = useCallback(() => {
      if (!showThumbnailCards || !onRequestThumbnails || !map || !cluster) return;

      try {
        const bounds = map.getBounds();
        const hasThumb = (p: string) => Boolean(getBestThumbnail(p));
        const missing: string[] = [];
        const missingSet = new Set<string>();
        const seenClusters = new Set<L.Layer>();

        for (const photo of photosRef.current) {
          if (missing.length >= 30) break;

          const marker = markersMapRef.current.get(photo.path);
          if (!marker) continue;

          if (!bounds.contains([photo.lat, photo.lon])) continue;

          const visibleParent = cluster.getVisibleParent(marker);
          if (!visibleParent) continue;

          if (visibleParent === marker) {
            if (!hasThumb(photo.path) && !missingSet.has(photo.path)) {
              missingSet.add(photo.path);
              missing.push(photo.path);
            }
          } else {
            if (seenClusters.has(visibleParent)) continue;
            seenClusters.add(visibleParent);

            const childMarkers = (visibleParent as L.MarkerCluster).getAllChildMarkers();
            const hasAnyCachedThumb = childMarkers.some((m) => {
              const p = (m as PhotoMarker).photoPath;
              return p && hasThumb(p);
            });

            if (!hasAnyCachedThumb && childMarkers.length > 0) {
              const repPath = (childMarkers[0] as PhotoMarker | undefined)?.photoPath;
              if (repPath && !hasThumb(repPath) && !missingSet.has(repPath)) {
                missingSet.add(repPath);
                missing.push(repPath);
              }
            }
          }
        }

        if (missing.length > 0) {
          onRequestThumbnails(missing);
        }
      } catch (err) {
        console.debug(err);
      }
    }, [showThumbnailCards, onRequestThumbnails, map, cluster]);

    // Sync markers with photos (O(N) using photosByPath)
    useEffect(() => {
      if (!cluster) return;

      const existingMarkers = markersMapRef.current;

      const markersToRemove: L.Marker[] = [];
      existingMarkers.forEach((marker, path) => {
        if (!photosByPath.has(path)) {
          markersToRemove.push(marker);
          existingMarkers.delete(path);
          prevThumbnailsMapRef.current.delete(path);
        }
      });
      if (markersToRemove.length > 0) {
        cluster.removeLayers(markersToRemove);
      }

      const markersToAdd: L.Marker[] = [];
      const markersToReposition: L.Marker[] = [];

      photos.forEach((photo) => {
        let marker = existingMarkers.get(photo.path);

        if (!marker) {
          const isSelected = selectedPathsSetRef.current.has(photo.path);
          const cachedThumb = getBestThumbnail(photo.path);
          if (cachedThumb) {
            prevThumbnailsMapRef.current.set(photo.path, cachedThumb);
          }

          const icon = !showThumbnailCardsRef.current
            ? createCustomPin(isSelected, photo.isRaw, photo.path)
            : cachedThumb
              ? createPhotoThumbnailPin(cachedThumb, isSelected, photo.isRaw, photo.filename, photo.path)
              : createThumbnailLoadingPin(isSelected, photo.isRaw, photo.filename, photo.path);

          marker = L.marker([photo.lat, photo.lon], {
            icon,
            title: photo.filename,
            draggable: false,
            autoPan: false,
          });
          (marker as PhotoMarker).photoPath = photo.path;

          existingMarkers.set(photo.path, marker);
          markersToAdd.push(marker);
        } else {
          (marker as PhotoMarker).photoPath = photo.path;
          const curLatLng = marker.getLatLng();
          if (Math.abs(curLatLng.lat - photo.lat) > 1e-6 || Math.abs(curLatLng.lng - photo.lon) > 1e-6) {
            markersToReposition.push(marker);
          }
        }
      });

      if (markersToReposition.length > 0) {
        cluster.removeLayers(markersToReposition);
        for (const m of markersToReposition) {
          const photoPath = (m as PhotoMarker).photoPath;
          const p = photoPath ? photosByPath.get(photoPath) : undefined;
          if (p) {
            m.setLatLng([p.lat, p.lon]);
          }
        }
        cluster.addLayers(markersToReposition);
      }

      if (markersToAdd.length > 0) {
        cluster.addLayers(markersToAdd);
      }

      const selectedPhoto = selectedPathRef.current ? photosByPath.get(selectedPathRef.current) || null : null;

      if (!hasInitialFitRef.current && photos.length > 0) {
        hasInitialFitRef.current = true;
        if (selectedPhoto) {
          hasZoomedToInitialRef.current = true;
          map.setView([selectedPhoto.lat, selectedPhoto.lon], 16);
        } else {
          hasZoomedToInitialRef.current = true;
          try {
            const latLngs = photos.map((p) => [p.lat, p.lon] as [number, number]);
            const bounds = L.latLngBounds(latLngs);
            if (bounds.isValid()) {
              map.fitBounds(bounds, { padding: [50, 50], maxZoom: 16 });
            }
          } catch (e) {
            console.error('Failed to fit bounds', e);
          }
        }
      }
    }, [cluster, photos, photosByPath, map]);

    useEffect(() => {
      if (!showThumbnailCards || !cluster) return;

      const debouncedReq = debounce(requestVisibleThumbnails, 250);
      map.on('moveend', debouncedReq);
      map.on('zoomend', debouncedReq);

      const timer = setTimeout(requestVisibleThumbnails, 400);

      return () => {
        map.off('moveend', debouncedReq);
        map.off('zoomend', debouncedReq);
        clearTimeout(timer);
        debouncedReq.cancel();
      };
    }, [map, cluster, showThumbnailCards, requestVisibleThumbnails]);

    // Compare a single resolved thumbnail URL (medium || thumb) per map marker
    useEffect(() => {
      if (!showThumbnailCards) return;

      const markersToRefresh: L.Marker[] = [];
      markersMapRef.current.forEach((marker, path) => {
        const bestUrl = mediumThumbnails[path] || thumbnails[path];
        if (!bestUrl || prevThumbnailsMapRef.current.get(path) === bestUrl) {
          return;
        }
        prevThumbnailsMapRef.current.set(path, bestUrl);

        const photo = photosByPath.get(path);
        if (photo) {
          const isSelected = selectedPathsSetRef.current.has(path);
          marker.setIcon(createPhotoThumbnailPin(bestUrl, isSelected, photo.isRaw, photo.filename, photo.path));
          markersToRefresh.push(marker);
        }
      });

      if (cluster && markersToRefresh.length > 0) {
        pendingRefreshMarkersRef.current.push(...markersToRefresh);
        if (refreshRafRef.current === null) {
          refreshRafRef.current = requestAnimationFrame(() => {
            refreshRafRef.current = null;
            const toRefresh = pendingRefreshMarkersRef.current;
            pendingRefreshMarkersRef.current = [];
            if (cluster && toRefresh.length > 0) {
              try {
                cluster.refreshClusters(toRefresh);
              } catch (err) {
                console.debug(err);
              }
            }
          });
        }
      }
    }, [thumbnails, mediumThumbnails, showThumbnailCards, photosByPath, cluster]);

    useEffect(() => {
      markersMapRef.current.forEach((marker, path) => {
        const photo = photosByPathRef.current.get(path);
        if (!photo) return;

        const isSelected = selectedPathsSetRef.current.has(path);
        if (!showThumbnailCards) {
          marker.setIcon(createCustomPin(isSelected, photo.isRaw, photo.path));
        } else {
          const thumb = getBestThumbnail(path);
          marker.setIcon(
            thumb
              ? createPhotoThumbnailPin(thumb, isSelected, photo.isRaw, photo.filename, photo.path)
              : createThumbnailLoadingPin(isSelected, photo.isRaw, photo.filename, photo.path),
          );
        }
      });

      if (cluster) {
        cluster.refreshClusters();
      }
    }, [showThumbnailCards, cluster]);

    useEffect(() => {
      const currentSet = new Set(multiSelectedPaths || []);
      const prevSet = prevSelectedPathsRef.current;

      const changedMarkers: L.Marker[] = [];

      prevSet.forEach((p) => {
        if (!currentSet.has(p)) {
          const marker = markersMapRef.current.get(p);
          const photo = photosByPath.get(p);
          if (marker && photo) {
            const thumb = getBestThumbnail(p);
            marker.setIcon(
              !showThumbnailCards
                ? createCustomPin(false, photo.isRaw, photo.path)
                : thumb
                  ? createPhotoThumbnailPin(thumb, false, photo.isRaw, photo.filename, photo.path)
                  : createThumbnailLoadingPin(false, photo.isRaw, photo.filename, photo.path),
            );
            changedMarkers.push(marker);
          }
        }
      });

      currentSet.forEach((p) => {
        if (!prevSet.has(p)) {
          const marker = markersMapRef.current.get(p);
          const photo = photosByPath.get(p);
          if (marker && photo) {
            const thumb = getBestThumbnail(p);
            marker.setIcon(
              !showThumbnailCards
                ? createCustomPin(true, photo.isRaw, photo.path)
                : thumb
                  ? createPhotoThumbnailPin(thumb, true, photo.isRaw, photo.filename, photo.path)
                  : createThumbnailLoadingPin(true, photo.isRaw, photo.filename, photo.path),
            );
            changedMarkers.push(marker);
          }
        }
      });

      prevSelectedPathsRef.current = currentSet;

      if (cluster && changedMarkers.length > 0) {
        try {
          cluster.refreshClusters(changedMarkers);
        } catch (err) {
          console.debug(err);
        }
      }

      if (!selectedPath) {
        elevateMarker(null);
        return;
      }

      if (isWheelSelectingRef.current) return;

      const marker = markersMapRef.current.get(selectedPath);
      const photo = photosByPath.get(selectedPath);

      if (marker && photo) {
        const visibleParent = cluster ? cluster.getVisibleParent(marker) : marker;
        const targetToElevate = visibleParent || marker;

        const thumb = getBestThumbnail(selectedPath);
        marker.setIcon(
          showThumbnailCards && thumb
            ? createPhotoThumbnailPin(thumb, true, photo.isRaw, photo.filename, photo.path)
            : showThumbnailCards
              ? createThumbnailLoadingPin(true, photo.isRaw, photo.filename, photo.path)
              : createCustomPin(true, photo.isRaw, photo.path),
        );
        elevateMarker(targetToElevate);

        if (visibleParent && visibleParent !== marker) {
          const clusterObj = visibleParent as PhotoMarkerCluster;
          const childMarkers = clusterObj.getAllChildMarkers();
          const childPaths = childMarkers
            .map((m) => (m as PhotoMarker).photoPath)
            .filter((p): p is string => Boolean(p));
          const idx = childPaths.indexOf(photo.path);
          if (idx !== -1) {
            clusterObj._activePhotoIndex = idx;
            const el = clusterObj.getElement();
            if (el) {
              const imgEl = el.querySelector('img');
              if (imgEl && thumb) {
                imgEl.src = thumb;
              }
              const badgeEl = el.querySelector('[data-cluster-badge]');
              if (badgeEl) {
                badgeEl.textContent = `${idx + 1}/${childPaths.length}`;
              }
            }
          }
        }
      }
    }, [multiSelectedPaths, selectedPath, photosByPath, showThumbnailCards, cluster, elevateMarker]);

    return null;
  },
);
