import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import { ImageFile } from '../../../../types/library';
import { Invokes } from '../../../../types/invokes';
import { useLibraryStore } from '../../../../store/useLibraryStore';
import { useEditorStore } from '../../../../store/useEditorStore';
import { getImageGps } from '../../../../utils/gpsUtils';
import { toDmsString } from './mapPins';

interface GpsUndoItem {
  path: string;
  previousLat: number | null;
  previousLon: number | null;
  hadNativeGps?: boolean;
}

interface GpsUndoAction {
  items: GpsUndoItem[];
}

const normalizePath = (p: string) => p.replace(/\\/g, '/').split('?vc=')[0];

interface UseMapGpsOptions {
  imageByPath: Map<string, ImageFile>;
  onPathsUpdated?: (paths: string[]) => void;
}

export function useMapGps({ imageByPath, onPathsUpdated }: UseMapGpsOptions) {
  const { t } = useTranslation();
  const undoStackRef = useRef<GpsUndoAction[]>([]);
  const [canUndo, setCanUndo] = useState(false);

  const resetUndo = useCallback(() => {
    undoStackRef.current = [];
    setCanUndo(false);
  }, []);

  const applyGpsToPhotosInternal = useCallback(
    async (
      paths: string[],
      lat: number | null,
      lon: number | null,
      recordUndo: boolean = true,
      customSuccessMsg?: string,
    ) => {
      if (paths.length === 0) return;

      const storeExifByPath = useLibraryStore.getState().exifByPath;

      const hadPreviousGps =
        lat !== null
          ? paths.some((p) => {
              const img = imageByPath.get(p);
              return Boolean(getImageGps(img, storeExifByPath?.[p]));
            })
          : false;

      if (recordUndo) {
        const undoItems: GpsUndoItem[] = [];
        for (const p of paths) {
          const img = imageByPath.get(p);
          const currentExif = storeExifByPath?.[p];
          const currentGps = getImageGps(img, currentExif);
          const hadNative = currentExif?.HasNativeGPS === 'true' || img?.exif?.HasNativeGPS === 'true';
          undoItems.push({
            path: p,
            previousLat: currentGps ? currentGps.lat : null,
            previousLon: currentGps ? currentGps.lon : null,
            hadNativeGps: hadNative,
          });
        }
        undoStackRef.current.push({ items: undoItems });
        setCanUndo(true);
      }

      try {
        await invoke(Invokes.SetGpsForPaths, {
          paths,
          latitude: lat,
          longitude: lon,
        });

        const updates: Record<string, string> = {};
        if (lat !== null && lon !== null) {
          updates.GPSLatitude = toDmsString(lat);
          updates.GPSLatitudeRef = lat >= 0 ? 'N' : 'S';
          updates.GPSLongitude = toDmsString(lon);
          updates.GPSLongitudeRef = lon >= 0 ? 'E' : 'W';
        }

        onPathsUpdated?.(paths);

        const pathsNormSet = new Set(paths.map(normalizePath));
        useLibraryStore.getState().setLibrary((state) => {
          const nextExifByPath = { ...state.exifByPath };
          const nextImageList = state.imageList.map((img) => {
            if (pathsNormSet.has(normalizePath(img.path))) {
              const baseExif = nextExifByPath[img.path] || img.exif;
              if (lat !== null && lon !== null) {
                const hasNative = baseExif?.HasNativeGPS === 'true';
                const modUpdate: Record<string, string> = hasNative ? { IsGpsModified: 'true' } : {};
                const updatedExif: Record<string, string> = { ...(baseExif || {}), ...updates, ...modUpdate };
                nextExifByPath[img.path] = updatedExif;
                return { ...img, is_edited: true, exif: updatedExif };
              } else if (baseExif) {
                const cleaned: Record<string, string> = { ...baseExif };
                delete cleaned.GPSLatitude;
                delete cleaned.GPSLatitudeRef;
                delete cleaned.GPSLongitude;
                delete cleaned.GPSLongitudeRef;
                delete cleaned.IsGpsModified;
                const hadNative = baseExif.HasNativeGPS === 'true';
                nextExifByPath[img.path] = cleaned;
                return { ...img, is_edited: hadNative ? true : img.is_edited, exif: cleaned };
              }
            }
            return img;
          });
          return { imageList: nextImageList, exifByPath: nextExifByPath };
        });

        useEditorStore.getState().setEditor((state) => {
          if (!state.selectedImage || !pathsNormSet.has(normalizePath(state.selectedImage.path))) {
            return state;
          }
          const latestExifByPath = useLibraryStore.getState().exifByPath;
          if (lat !== null && lon !== null) {
            const hasNative =
              state.selectedImage.exif?.HasNativeGPS === 'true' ||
              latestExifByPath?.[state.selectedImage.path]?.HasNativeGPS === 'true';
            const modUpdate: Record<string, string> = hasNative ? { IsGpsModified: 'true' } : {};
            return {
              selectedImage: {
                ...state.selectedImage,
                exif: { ...(state.selectedImage.exif || {}), ...updates, ...modUpdate },
              },
            };
          } else if (state.selectedImage.exif) {
            const cleaned = { ...state.selectedImage.exif };
            delete cleaned.GPSLatitude;
            delete cleaned.GPSLatitudeRef;
            delete cleaned.GPSLongitude;
            delete cleaned.GPSLongitudeRef;
            delete cleaned.IsGpsModified;
            return {
              selectedImage: {
                ...state.selectedImage,
                exif: cleaned,
              },
            };
          }
          return state;
        });

        if (customSuccessMsg) {
          toast.success(customSuccessMsg);
        } else if (lat !== null) {
          if (hadPreviousGps) {
            toast.success(
              t('library.map.repositionedSuccess', {
                count: paths.length,
                defaultValue:
                  paths.length === 1
                    ? 'Photo repositioned successfully'
                    : `${paths.length} photos repositioned successfully`,
              }),
            );
          } else {
            toast.success(
              t('library.map.geotagSuccess', {
                count: paths.length,
                defaultValue:
                  paths.length === 1 ? 'Photo geotagged successfully' : `Successfully geotagged ${paths.length} photos`,
              }),
            );
          }
        } else {
          toast.info(
            t('library.map.geotagRemoved', {
              count: paths.length,
              defaultValue:
                paths.length === 1 ? 'GPS coordinates removed' : `GPS coordinates removed for ${paths.length} photos`,
            }),
          );
        }
      } catch (err) {
        console.error('Failed to set GPS coordinates', err);
        toast.error(
          t('library.map.errorSavingGps', {
            defaultValue: `Error saving GPS coordinates: ${err}`,
            err: String(err),
          }),
        );
      }
    },
    [t, imageByPath, onPathsUpdated],
  );

  const applyGpsToPhotos = useCallback(
    (paths: string[], lat: number | null, lon: number | null) => {
      return applyGpsToPhotosInternal(paths, lat, lon, true);
    },
    [applyGpsToPhotosInternal],
  );

  const handleUndoGps = useCallback(async () => {
    const action = undoStackRef.current.pop();
    setCanUndo(undoStackRef.current.length > 0);
    if (!action || action.items.length === 0) return;

    const groups = new Map<string, { lat: number | null; lon: number | null; paths: string[] }>();
    for (const item of action.items) {
      const key = `${item.previousLat}_${item.previousLon}`;
      if (!groups.has(key)) {
        groups.set(key, { lat: item.previousLat, lon: item.previousLon, paths: [] });
      }
      groups.get(key)!.paths.push(item.path);
    }

    for (const group of groups.values()) {
      await applyGpsToPhotosInternal(group.paths, group.lat, group.lon, false);
    }

    toast.info(t('library.map.undoSuccess', { defaultValue: 'GPS change undone' }));
  }, [applyGpsToPhotosInternal, t]);

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && (e.key === 'z' || e.key === 'Z') && !e.shiftKey) {
        if (undoStackRef.current.length > 0) {
          e.preventDefault();
          e.stopPropagation();
          handleUndoGps();
        }
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [handleUndoGps]);

  const handleRevertGps = useCallback(
    async (path: string) => {
      const targetNorm = normalizePath(path);
      const storeExifByPath = useLibraryStore.getState().exifByPath;

      const img = imageByPath.get(path);
      const currentExif = storeExifByPath?.[path];
      const currentGps = getImageGps(img || ({ path, is_raw: false } as ImageFile), currentExif);
      if (currentGps) {
        undoStackRef.current.push({
          items: [
            {
              path,
              previousLat: currentGps.lat,
              previousLon: currentGps.lon,
              hadNativeGps: currentExif?.HasNativeGPS === 'true' || img?.exif?.HasNativeGPS === 'true',
            },
          ],
        });
        setCanUndo(true);
      }

      try {
        const result = await invoke<Record<string, [number, number] | null>>(Invokes.RevertGpsForPaths, {
          paths: [path],
        });
        const coords = result[path] !== undefined ? result[path] : result[targetNorm];

        if (coords) {
          const [lat, lon] = coords;
          const updates: Record<string, string> = {
            GPSLatitude: toDmsString(lat),
            GPSLatitudeRef: lat >= 0 ? 'N' : 'S',
            GPSLongitude: toDmsString(lon),
            GPSLongitudeRef: lon >= 0 ? 'E' : 'W',
            HasNativeGPS: 'true',
          };

          useLibraryStore.getState().setLibrary((state) => {
            const nextExifByPath = { ...state.exifByPath };
            const nextImageList = state.imageList.map((i) => {
              if (normalizePath(i.path) === targetNorm) {
                const currentExifMap = nextExifByPath[i.path]
                  ? { ...nextExifByPath[i.path] }
                  : i.exif
                    ? { ...i.exif }
                    : {};
                delete currentExifMap.IsGpsModified;
                const updatedExif = { ...currentExifMap, ...updates };
                nextExifByPath[i.path] = updatedExif;
                return { ...i, is_edited: false, exif: updatedExif };
              }
              return i;
            });
            return { imageList: nextImageList, exifByPath: nextExifByPath };
          });

          useEditorStore.getState().setEditor((state) => {
            if (!state.selectedImage || normalizePath(state.selectedImage.path) !== targetNorm) {
              return state;
            }
            const currentEditorExif = state.selectedImage.exif ? { ...state.selectedImage.exif } : {};
            delete currentEditorExif.IsGpsModified;
            return {
              selectedImage: {
                ...state.selectedImage,
                is_edited: false,
                exif: { ...currentEditorExif, ...updates },
              },
            };
          });

          toast.success(
            t('library.map.revertSuccess', {
              count: 1,
              defaultValue: 'Restored original camera GPS coordinates for 1 photo',
            }),
          );
        } else {
          useLibraryStore.getState().setLibrary((state) => {
            const nextExifByPath = { ...state.exifByPath };
            const nextImageList = state.imageList.map((i) => {
              if (normalizePath(i.path) === targetNorm) {
                const cleaned = nextExifByPath[i.path] ? { ...nextExifByPath[i.path] } : i.exif ? { ...i.exif } : {};
                delete cleaned.GPSLatitude;
                delete cleaned.GPSLatitudeRef;
                delete cleaned.GPSLongitude;
                delete cleaned.GPSLongitudeRef;
                delete cleaned.IsGpsModified;
                cleaned.HasNativeGPS = 'false';
                nextExifByPath[i.path] = cleaned;
                return { ...i, is_edited: false, exif: cleaned };
              }
              return i;
            });
            return { imageList: nextImageList, exifByPath: nextExifByPath };
          });

          useEditorStore.getState().setEditor((state) => {
            if (!state.selectedImage || normalizePath(state.selectedImage.path) !== targetNorm) {
              return state;
            }
            const cleaned = state.selectedImage.exif ? { ...state.selectedImage.exif } : {};
            delete cleaned.GPSLatitude;
            delete cleaned.GPSLatitudeRef;
            delete cleaned.GPSLongitude;
            delete cleaned.GPSLongitudeRef;
            delete cleaned.IsGpsModified;
            cleaned.HasNativeGPS = 'false';
            return { selectedImage: { ...state.selectedImage, is_edited: false, exif: cleaned } };
          });

          toast.info(
            t('library.map.revertCleared', {
              defaultValue: 'Cleared GPS coordinates (no original camera GPS)',
            }),
          );
        }
      } catch (err) {
        console.error('Failed to revert GPS coordinates', err);
        toast.error(
          t('library.map.errorSavingGps', {
            defaultValue: `Error saving GPS coordinates: ${err}`,
            err: String(err),
          }),
        );
      }
    },
    [t, imageByPath],
  );

  return {
    canUndo,
    resetUndo,
    applyGpsToPhotos,
    handleUndoGps,
    handleRevertGps,
  };
}
