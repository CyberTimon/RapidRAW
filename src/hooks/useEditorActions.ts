import { useCallback, useEffect, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import { TFunction } from 'i18next';
import { SignalHigh, SignalLow, SignalMedium } from 'lucide-react';
import {
  useEditorStore,
  debouncedSave,
  debouncedSetHistory,
  getZoomContentSize,
  type EditVersionsState,
} from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { adjustmentsFromMetadata, getDefaultAdjustmentsFor } from '../utils/developDefaults';
import { useProcessStore } from '../store/useProcessStore';
import { useUIStore } from '../store/useUIStore';
import {
  Adjustments,
  AiPatch,
  AutoAdjustMode,
  CROP_GEOMETRY_KEYS,
  INITIAL_ADJUSTMENTS,
  COPYABLE_ADJUSTMENT_KEYS,
  FACIAL_REFINE_COPY_KEY,
  FACIAL_REFINE_TEMPLATE_KEY,
  LENS_CORRECTION_AUTO,
  PasteMode,
  copyableAdjustments,
  facialRefineTemplateOf,
  isSameCropGeometry,
  pastePatch,
  getActiveTools,
  mergeActiveTools,
  normalizeLoadedAdjustments,
  setToolActive,
} from '../utils/adjustments';
import { calculateAutoCropForRotation, calculateCenteredCrop } from '../utils/cropUtils';
import originalAdjustmentKeys from '../utils/originalAdjustmentKeys.json';
import { CompareMode } from '../types/settings';
import { Invokes } from '../types/invokes';
import { Option, Panel } from '../types/ui';
import { SelectedImage } from '../types/editor';
import { globalImageCache } from '../utils/ImageLRUCache';
import { withAnchors } from '../utils/maskUtils';
import { getDevicePixelRatio } from '../utils/displayScale';
import {
  photoEditorImage,
  programCanvas,
  routeLookCopy,
  routeLookPaste,
  routeLookPatch,
} from '../store/videoIntegration';

export { debouncedSave, debouncedSetHistory };

const AUTO_ADJUST_MODE_ICONS: Record<AutoAdjustMode, any> = {
  [AutoAdjustMode.Subtle]: SignalLow,
  [AutoAdjustMode.Normal]: SignalMedium,
  [AutoAdjustMode.Strong]: SignalHigh,
};

export const buildAutoAdjustModeOptions = (t: TFunction, onSelect: (mode: AutoAdjustMode) => void): Option[] =>
  Object.values(AutoAdjustMode).map((mode) => ({
    label: t(`contextMenus.autoAdjustModes.${mode}`),
    icon: AUTO_ADJUST_MODE_ICONS[mode],
    onClick: () => onSelect(mode),
  }));

const waitForImageReady = (path: string) =>
  new Promise<boolean>((resolve) => {
    const unsubscribe = useEditorStore.subscribe((state) => {
      if (state.selectedImage?.path !== path) {
        unsubscribe();
        resolve(false);
      } else if (state.selectedImage.isReady) {
        unsubscribe();
        resolve(true);
      }
    });
  });

export const withRotation = (adjustments: Adjustments, image: SelectedImage | null, rotation: number): Adjustments => ({
  ...adjustments,
  rotation,
  crop:
    image?.width && image?.height
      ? calculateAutoCropForRotation(
          image.width,
          image.height,
          adjustments.orientationSteps || 0,
          adjustments.aspectRatio,
          rotation,
          adjustments.crop,
          rotation - (adjustments.rotation || 0),
        )
      : adjustments.crop,
});

const ORIGINAL_PRESERVED_KEYS = [...originalAdjustmentKeys.preserved, ...originalAdjustmentKeys.crop] as Array<
  keyof Adjustments
>;

export const getOriginalAdjustments = (adjustments: Adjustments): Adjustments => {
  const original = { ...INITIAL_ADJUSTMENTS };
  ORIGINAL_PRESERVED_KEYS.forEach((key) => {
    (original as any)[key] = adjustments[key];
  });
  return original;
};

const FRAME_KEYS = [
  ...new Set([
    ...CROP_GEOMETRY_KEYS,
    ...originalAdjustmentKeys.crop,
    'lensCorrectionMode',
    'lensMaker',
    'lensModel',
    'lensDistortionAmount',
    'lensDistortionEnabled',
  ]),
] as Array<keyof Adjustments>;

const HOVER_LEAVE_DELAY_MS = 150;

const withFrameOf = (next: Adjustments, frame: Adjustments): Adjustments => ({
  ...next,
  ...Object.fromEntries(FRAME_KEYS.map((key) => [key, frame[key]])),
});

export const withLut = (
  adjustments: Adjustments,
  lut: { path: string; name: string; isBuiltIn: boolean; size?: number },
): Adjustments => ({
  ...adjustments,
  lutPath: lut.path,
  lutName: lut.name,
  lutSize: lut.size ?? adjustments.lutSize,
  lutIntensity: adjustments.lutPath ? (adjustments.lutIntensity ?? 100) : 100,
  lutIsSceneReferred: lut.isBuiltIn,
  activeTools: setToolActive(getActiveTools(adjustments), 'lut', true),
});

type HoverBuild = (adjustments: Adjustments) => Adjustments;

export function useHoverPreview() {
  const isPreviewingRef = useRef(false);
  const leaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const show = useCallback((build: HoverBuild | null) => {
    if (leaveTimerRef.current) {
      clearTimeout(leaveTimerRef.current);
      leaveTimerRef.current = null;
    }
    if (!build && !isPreviewingRef.current) return;
    isPreviewingRef.current = !!build;
    useEditorStore.getState().setEditor((state) => {
      if (state.showOriginal || (build && (!state.selectedImage?.isReady || state.isSliderDragging))) return state;
      const previewOverride = build ? withFrameOf(build(state.adjustments), state.adjustments) : null;
      return previewOverride === state.previewOverride ? state : { previewOverride };
    });
  }, []);

  const leave = useCallback(() => {
    if (leaveTimerRef.current || !isPreviewingRef.current) return;
    leaveTimerRef.current = setTimeout(() => show(null), HOVER_LEAVE_DELAY_MS);
  }, [show]);

  useEffect(() => () => show(null), [show]);

  return useMemo(() => ({ show, leave }), [show, leave]);
}

interface CompareSource {
  adjustments: Adjustments;
  compareVersion: number | null;
  editVersions: EditVersionsState | null;
  selectedImage: SelectedImage | null;
}

/** What "before" shows: another edit version of the photo, framed like the live one, or the unedited photo. */
export const getCompareAdjustments = ({
  adjustments,
  compareVersion,
  editVersions,
  selectedImage,
}: CompareSource): Adjustments => {
  const version =
    editVersions &&
    compareVersion !== null &&
    editVersions.path === selectedImage?.path &&
    compareVersion !== editVersions.active
      ? editVersions.versions[compareVersion]
      : undefined;
  return version ? withFrameOf(version, adjustments) : getOriginalAdjustments(adjustments);
};

/** Another picture cannot replace the photo in the viewer, so it is always compared split. */
export const getCompareState = (mode: CompareMode, state: CompareSource & { isComparingReference?: boolean }) =>
  mode === 'toggle' && !state.isComparingReference
    ? { showOriginal: true, previewOverride: getCompareAdjustments(state), compareView: 'off' as const }
    : { showOriginal: false, previewOverride: null, compareView: mode === 'toggle' ? ('vertical' as const) : mode };

export const reloadAdjustmentsForPaths = async (paths: string[]) => {
  const { setEditor, resetHistory } = useEditorStore.getState();
  const selectedImage = photoEditorImage();
  const { libraryActivePath, setLibrary } = useLibraryStore.getState();
  if (selectedImage && paths.includes(selectedImage.path)) {
    const meta: any = await invoke(Invokes.LoadMetadata, { path: selectedImage.path });
    if (meta.adjustments && !meta.adjustments.is_null) {
      const normalized = normalizeLoadedAdjustments(meta.adjustments);
      setEditor({ adjustments: normalized });
      resetHistory(normalized);
    }
  }
  if (libraryActivePath && paths.includes(libraryActivePath)) {
    const meta: any = await invoke(Invokes.LoadMetadata, { path: libraryActivePath });
    if (meta.adjustments && !meta.adjustments.is_null) {
      setLibrary({ libraryActiveAdjustments: normalizeLoadedAdjustments(meta.adjustments) });
    }
  }
};

export const applyCrop = () => {
  useEditorStore.getState().setEditor({ isStraightenActive: false, liveRotation: null });
  useUIStore.getState().setPanel(Panel.Adjustments);
};

export const cancelCrop = () => {
  const { cropSessionSnapshot, selectedImage, adjustments, setEditor } = useEditorStore.getState();
  applyCrop();
  if (cropSessionSnapshot && cropSessionSnapshot.path === (selectedImage?.path ?? null)) {
    const { geometry } = cropSessionSnapshot;
    if (!isSameCropGeometry(adjustments, geometry)) {
      setEditor((state) => {
        const newAdjustments = { ...state.adjustments, ...geometry };
        debouncedSetHistory(newAdjustments);
        return {
          adjustments: newAdjustments,
          ...(state.showOriginal ? { showOriginal: false, previewOverride: null } : {}),
        };
      });
    }
  }
};

export const adjustmentsCopySource = () => {
  const selectedImage = photoEditorImage();
  const { libraryActivePath, multiSelectedPaths } = useLibraryStore.getState();
  const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
  return editingPath || libraryActivePath || multiSelectedPaths[0] || selectedImage?.path;
};

export function useEditorActions() {
  const { t } = useTranslation();
  const setEditor = useEditorStore((s) => s.setEditor);

  const setAdjustments = useCallback(
    (value: Partial<Adjustments> | ((prev: Adjustments) => Adjustments), label?: string) => {
      // A labelled action gets its own history step instead of merging with pending slider edits.
      if (label) debouncedSetHistory.flush();
      setEditor((state) => {
        const prev = state.adjustments;
        const newAdjustments = withAnchors(typeof value === 'function' ? value(prev) : { ...prev, ...value });
        if (newAdjustments === prev) return state;
        debouncedSetHistory(newAdjustments, label);
        return {
          adjustments: newAdjustments,
          ...(state.showOriginal ? { showOriginal: false, previewOverride: null } : {}),
        };
      });
      if (label) debouncedSetHistory.flush();
    },
    [setEditor],
  );

  const handleRotate = useCallback(
    (degrees: number) => {
      const { selectedImage, adjustments } = useEditorStore.getState();
      const increment = degrees > 0 ? 1 : 3;
      const newAspectRatio = adjustments.aspectRatio ? 1 / adjustments.aspectRatio : adjustments.aspectRatio;
      const newOrientationSteps = ((adjustments.orientationSteps || 0) + increment) % 4;
      const newCrop =
        selectedImage?.width && selectedImage?.height
          ? calculateCenteredCrop(selectedImage.width, selectedImage.height, newOrientationSteps, newAspectRatio)
          : null;

      setAdjustments((prev) => ({
        ...prev,
        aspectRatio: newAspectRatio,
        orientationSteps: newOrientationSteps,
        rotation: 0,
        crop: newCrop,
      }));
    },
    [setAdjustments],
  );

  const handleAutoAdjustments = useCallback(
    async (mode: AutoAdjustMode = AutoAdjustMode.Normal) => {
      const selectedImage = useEditorStore.getState().selectedImage;
      if (!selectedImage?.isReady) return;
      try {
        const autoAdjustments: Adjustments = await invoke(Invokes.CalculateAutoAdjustments, {
          jsAdjustments: useEditorStore.getState().adjustments,
          mode,
        });
        setAdjustments(
          (prev: Adjustments) => ({
            ...prev,
            ...autoAdjustments,
            activeTools: mergeActiveTools(prev, autoAdjustments),
          }),
          t('contextMenus.editor.autoAdjust'),
        );
      } catch (err) {
        toast.error(`Failed to apply auto adjustments: ${err}`);
      }
    },
    [setAdjustments, t],
  );

  const handleAutoStraighten = useCallback(async () => {
    const { selectedImage, isAutoStraightening } = useEditorStore.getState();
    if (!selectedImage || isAutoStraightening) return;
    setEditor({ isAutoStraightening: true });
    try {
      if (!selectedImage.isReady && !(await waitForImageReady(selectedImage.path))) return;
      const rotation: number | null = await invoke(Invokes.CalculateAutoStraighten, {
        jsAdjustments: useEditorStore.getState().adjustments,
      });
      const loadedImage = useEditorStore.getState().selectedImage;
      if (loadedImage?.path !== selectedImage.path) return;
      if (rotation === null) {
        toast.info(t('editor.crop.autoStraightenNoLines'));
        return;
      }
      setEditor({ liveRotation: null, isStraightenActive: false });
      setAdjustments((prev: Adjustments) => withRotation(prev, loadedImage, rotation));
    } catch (err) {
      toast.error(t('editor.crop.autoStraightenFailed', { error: String(err) }));
    } finally {
      setEditor({ isAutoStraightening: false });
    }
  }, [setAdjustments, setEditor, t]);

  const toggleCompare = useCallback(() => {
    const mode = useSettingsStore.getState().appSettings?.compareMode ?? 'toggle';
    setEditor((state) =>
      state.showOriginal || state.compareView !== 'off'
        ? { showOriginal: false, previewOverride: null, compareView: 'off' }
        : getCompareState(mode, state),
    );
  }, [setEditor]);

  const selectCompareMode = useCallback(
    (mode: CompareMode) => {
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();
      if (appSettings) handleSettingsChange({ ...appSettings, compareMode: mode });
      setEditor((state) => getCompareState(mode, state));
    },
    [setEditor],
  );

  const handleLutSelect = useCallback(
    async (path: string, isBuiltIn: boolean = false) => {
      const isAndroid = useSettingsStore.getState().osPlatform === 'android';
      try {
        const result: { size: number } = await invoke('load_and_parse_lut', { path });
        const name =
          isAndroid && path.startsWith('content://')
            ? await invoke<string>('resolve_android_content_uri_name', { uriStr: path })
            : path.split(/[\\/]/).pop() || 'LUT';
        setAdjustments((prev: Adjustments) => withLut(prev, { path, name, isBuiltIn, size: result.size }));
      } catch (err) {
        toast.error(`Failed to load LUT: ${err}`);
      }
    },
    [setAdjustments],
  );

  const handleResetAdjustments = useCallback(
    (paths?: string[], toNeutral = false) => {
      const { multiSelectedPaths } = useLibraryStore.getState();
      const pathsToReset = paths || multiSelectedPaths;
      if (pathsToReset.length === 0) return;

      pathsToReset.forEach((p) => globalImageCache.delete(p));
      debouncedSetHistory.cancel();

      const resetTarget = (path: string) =>
        toNeutral ? Promise.resolve(structuredClone(INITIAL_ADJUSTMENTS)) : getDefaultAdjustmentsFor(path);

      invoke(Invokes.ResetAdjustmentsForPaths, { paths: pathsToReset, toNeutral })
        .then(async () => {
          const { libraryActivePath, setLibrary } = useLibraryStore.getState();
          const { resetHistory } = useEditorStore.getState();
          const selectedImage = photoEditorImage();
          if (libraryActivePath && pathsToReset.includes(libraryActivePath))
            resetTarget(libraryActivePath)
              .then((adjustments) => setLibrary({ libraryActiveAdjustments: adjustments }))
              .catch((err) => console.error('Failed to load default adjustments:', err));
          if (selectedImage && pathsToReset.includes(selectedImage.path)) {
            const resetData = { ...(await resetTarget(selectedImage.path)), aiPatches: [] };
            if (useEditorStore.getState().selectedImage?.path !== selectedImage.path) return;
            resetHistory(resetData);
            setEditor({ adjustments: resetData });
          }
        })
        .catch((err) => toast.error(`Failed to reset adjustments: ${err}`));
    },
    [setEditor],
  );

  const handleAutoLensCorrection = useCallback(
    (paths?: string[]) => {
      const { multiSelectedPaths } = useLibraryStore.getState();
      const { selectedImage } = useEditorStore.getState();

      const pathsToUpdate =
        paths && paths.length > 0
          ? paths
          : multiSelectedPaths.length > 0
            ? multiSelectedPaths
            : selectedImage
              ? [selectedImage.path]
              : [];

      const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
      const batchPaths = pathsToUpdate.filter((path) => path !== editingPath);
      if (batchPaths.length < pathsToUpdate.length) {
        setAdjustments((prev: Adjustments) => ({ ...prev, ...LENS_CORRECTION_AUTO }));
      }
      if (batchPaths.length === 0) return;

      batchPaths.forEach((p) => globalImageCache.delete(p));

      invoke('apply_auto_lens_correction_to_paths', { paths: batchPaths })
        .then(() => reloadAdjustmentsForPaths(batchPaths))
        .catch((err) => toast.error(`Failed to apply auto lens correction: ${err}`));
    },
    [setAdjustments],
  );

  const handleAutoStraightenPaths = useCallback(
    (paths: string[]) => {
      const { selectedImage } = useEditorStore.getState();
      const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
      const batchPaths = paths.filter((path) => path !== editingPath);
      if (batchPaths.length < paths.length) {
        handleAutoStraighten();
      }
      if (batchPaths.length === 0) return;
      batchPaths.forEach((p) => globalImageCache.delete(p));
      invoke(Invokes.ApplyAutoStraightenToPaths, { paths: batchPaths })
        .then(() => reloadAdjustmentsForPaths(batchPaths))
        .catch((err) => toast.error(t('editor.crop.autoStraightenFailed', { error: String(err) })));
    },
    [handleAutoStraighten, t],
  );

  const handleEnableAdjustments = useCallback(
    (paths: string[], patch: Partial<Adjustments>) => {
      if (routeLookPatch(patch)) return;
      const { selectedImage } = useEditorStore.getState();
      const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
      const batchPaths = paths.filter((path) => path !== editingPath);
      if (batchPaths.length < paths.length) {
        setAdjustments((prev: Adjustments) => ({ ...prev, ...patch }));
      }
      if (batchPaths.length === 0) return;
      batchPaths.forEach((p) => globalImageCache.delete(p));
      invoke(Invokes.ApplyAdjustmentsToPaths, { paths: batchPaths, adjustments: patch })
        .then(() => reloadAdjustmentsForPaths(batchPaths))
        .catch((err) => toast.error(`Failed to apply adjustments: ${err}`));
    },
    [setAdjustments],
  );

  const handleCopyAdjustments = useCallback(async (pathOrEvent?: string | any) => {
    if (routeLookCopy()) return;
    const pathOverride = typeof pathOrEvent === 'string' ? pathOrEvent : undefined;
    const { adjustments } = useEditorStore.getState();
    const selectedImage = photoEditorImage();
    let sourceAdjustments: any = null;

    const pathToCopyFrom = pathOverride || adjustmentsCopySource();

    if (selectedImage && pathToCopyFrom === selectedImage.path) {
      sourceAdjustments = adjustments;
    } else if (pathToCopyFrom) {
      try {
        const meta: any = await invoke(Invokes.LoadMetadata, { path: pathToCopyFrom });
        sourceAdjustments = adjustmentsFromMetadata(meta?.adjustments);
      } catch (err) {
        toast.error(`Failed to load metadata for copying: ${err}`);
        return;
      }
    }

    if (!sourceAdjustments) return;

    const adjustmentsToCopy: any = copyableAdjustments(sourceAdjustments);
    adjustmentsToCopy[FACIAL_REFINE_COPY_KEY] = facialRefineTemplateOf(sourceAdjustments);
    const copiedAdjustmentsDefaults = pathToCopyFrom
      ? await getDefaultAdjustmentsFor(pathToCopyFrom).catch(() => null)
      : null;
    useEditorStore.getState().setEditor({ copiedAdjustments: adjustmentsToCopy, copiedAdjustmentsDefaults });
    useProcessStore.getState().setProcess({ isCopied: true });
  }, []);

  const handlePasteAdjustments = useCallback(
    (paths?: string[]) => {
      if (routeLookPaste()) return;
      const { copiedAdjustments, copiedAdjustmentsDefaults } = useEditorStore.getState();
      const selectedImage = photoEditorImage();
      const { multiSelectedPaths } = useLibraryStore.getState();
      const { appSettings } = useSettingsStore.getState();
      const { setProcess } = useProcessStore.getState();

      if (!copiedAdjustments || !appSettings) return;

      const { mode, includedAdjustments } = appSettings.copyPasteSettings ?? {
        mode: PasteMode.Merge,
        includedAdjustments: COPYABLE_ADJUSTMENT_KEYS,
      };
      const adjustmentsToApply: Partial<Adjustments> = pastePatch(copiedAdjustments, copiedAdjustmentsDefaults, {
        mode,
        includedAdjustments: includedAdjustments.filter((key) => key !== FACIAL_REFINE_COPY_KEY),
      });

      if (includedAdjustments.includes(FACIAL_REFINE_COPY_KEY)) {
        // The faces of each image are found again, so only their settings travel.
        const template = (copiedAdjustments as any)[FACIAL_REFINE_COPY_KEY];
        if (Array.isArray(template) && (template.length > 0 || mode !== PasteMode.Merge)) {
          adjustmentsToApply[FACIAL_REFINE_TEMPLATE_KEY] = template;
        }
      }

      if (Object.keys(adjustmentsToApply).length === 0) {
        setProcess({ isPasted: true });
        return;
      }

      const pathsToUpdate =
        paths || (multiSelectedPaths.length > 0 ? multiSelectedPaths : selectedImage ? [selectedImage.path] : []);
      if (pathsToUpdate.length === 0) return;

      pathsToUpdate.forEach((p) => globalImageCache.delete(p));

      const openPath = selectedImage && pathsToUpdate.includes(selectedImage.path) ? selectedImage.path : null;
      if (openPath) {
        debouncedSave.flush();
      }

      invoke(Invokes.ApplyAdjustmentsToPaths, { paths: pathsToUpdate, adjustments: adjustmentsToApply })
        .then(async () => {
          if (!openPath) return;
          const meta: any = await invoke(Invokes.LoadMetadata, { path: openPath });
          if (!meta.adjustments || useEditorStore.getState().selectedImage?.path !== openPath) return;

          const pasted = Object.fromEntries(Object.keys(adjustmentsToApply).map((key) => [key, meta.adjustments[key]]));
          // When the faces were already retouched, the patches made for them come along.
          const facesDone =
            FACIAL_REFINE_TEMPLATE_KEY in adjustmentsToApply &&
            meta.adjustments[FACIAL_REFINE_TEMPLATE_KEY] === undefined;
          setAdjustments((prev: any) => {
            const next = { ...prev, ...pasted };
            if (facesDone) {
              delete next[FACIAL_REFINE_TEMPLATE_KEY];
              next.aiPatches = [
                ...(prev.aiPatches || []).filter((p: AiPatch) => !p.faceRefine),
                ...(meta.adjustments.aiPatches || []).filter((p: AiPatch) => p.faceRefine),
              ];
            }
            return next;
          }, t('contextMenus.editor.pasteAdjustments'));
        })
        .catch((err) => toast.error(`Failed to paste adjustments: ${err}`));

      setProcess({ isPasted: true });
    },
    [setAdjustments, t],
  );

  const handleZoomChange = useCallback((zoomValue: number, fitToWindow: boolean = false) => {
    const editorState = useEditorStore.getState();
    const { baseRenderSize } = editorState;
    const dpr = getDevicePixelRatio();
    let targetZoomPercent: number;

    const { width: contentWidth, height: contentHeight } = getZoomContentSize(editorState, programCanvas());

    if (fitToWindow) {
      if (contentWidth > 0 && contentHeight > 0 && baseRenderSize.width > 0 && baseRenderSize.height > 0) {
        const contentAspect = contentWidth / contentHeight;
        const baseAspect = baseRenderSize.width / baseRenderSize.height;
        targetZoomPercent =
          contentAspect > baseAspect ? baseRenderSize.width / contentWidth : baseRenderSize.height / contentHeight;
      } else {
        targetZoomPercent = 1.0;
      }
    } else {
      targetZoomPercent = zoomValue / dpr;
    }

    targetZoomPercent = Math.max(0.1 / dpr, Math.min(2.0, targetZoomPercent));

    let transformZoom = 1.0;
    if (contentWidth > 0 && contentHeight > 0 && baseRenderSize.width > 0 && baseRenderSize.height > 0) {
      const contentAspect = contentWidth / contentHeight;
      const baseAspect = baseRenderSize.width / baseRenderSize.height;
      if (contentAspect > baseAspect) {
        transformZoom = (targetZoomPercent * contentWidth) / baseRenderSize.width;
      } else {
        transformZoom = (targetZoomPercent * contentHeight) / baseRenderSize.height;
      }
    }
    useEditorStore.getState().setEditor({ zoom: transformZoom });
  }, []);

  return {
    setAdjustments,
    handleRotate,
    handleAutoAdjustments,
    handleAutoStraighten,
    handleAutoStraightenPaths,
    handleLutSelect,
    handleResetAdjustments,
    handleAutoLensCorrection,
    handleEnableAdjustments,
    handleCopyAdjustments,
    handlePasteAdjustments,
    handleZoomChange,
    toggleCompare,
    selectCompareMode,
  };
}
