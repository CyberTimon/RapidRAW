import { useCallback, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { useEditorStore } from '../store/useEditorStore';
import { useProcessStore } from '../store/useProcessStore';
import { reloadAdjustmentsForPaths, useEditorActions } from './useEditorActions';
import { useCloudStore } from '../store/useCloudStore';
import { Adjustments, AiPatch, InpaintMode, MaskContainer, Coord, isStampPatch } from '../utils/adjustments';
import { SubMask } from '../types/masks';
import { geometryAnchor } from '../utils/maskUtils';
import { globalImageCache } from '../utils/ImageLRUCache';
import { Invokes } from '../types/invokes';
import { findStampSource, photoEditorImage, prepareClipMaps, videoKind } from '../store/videoIntegration';
import { editItemLook, getVideo } from '../store/useVideoStore';

const unretouched = (adjustments: Adjustments) => ({
  ...adjustments,
  aiPatches: [],
  masks: [],
  lensBlurDepthMap: null,
  relightNormalMap: null,
  fogDepthMap: null,
  motionBlurDepthMap: null,
});

type Container = MaskContainer | AiPatch;

interface EditTarget {
  path: string;
  itemId: string | null;
}

const editTarget = (): EditTarget | null => {
  const path = useEditorStore.getState().selectedImage?.path;
  const itemId = videoKind() === 'project' ? getVideo().editorItemId : null;
  return path && (itemId || videoKind() !== 'project') ? { path, itemId } : null;
};

const isTargetShown = ({ path, itemId }: EditTarget) => {
  if (itemId) return getVideo().editorItemId === itemId;
  const image = photoEditorImage();
  return image?.path === path && image.isReady;
};

const containerKeyOf = (adjustments: Adjustments, subMaskId: string) =>
  adjustments.aiPatches?.some((p) => p.subMasks.some((sm) => sm.id === subMaskId)) ? 'aiPatches' : 'masks';

const updateWhere = <T>(items: Array<T>, matches: (item: T) => boolean, update: (item: T) => T) =>
  items?.some(matches) ? items.map((item) => (matches(item) ? update(item) : item)) : items;

export function useAiMasking() {
  const { setAdjustments } = useEditorActions();
  const setEditor = useEditorStore((state) => state.setEditor);
  const getToken = useCloudStore((s) => s.getToken);
  const registerAiTask = useProcessStore((state) => state.registerAiTask);
  const unregisterAiTask = useProcessStore((state) => state.unregisterAiTask);

  const updateSubMask = useCallback(
    (subMaskId: string, updatedData: any) => {
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        masks: prev.masks.map((c: MaskContainer) => ({
          ...c,
          subMasks: c.subMasks.map((sm: SubMask) => (sm.id === subMaskId ? { ...sm, ...updatedData } : sm)),
        })),
        aiPatches: (prev.aiPatches || []).map((p: AiPatch) => ({
          ...p,
          subMasks: p.subMasks.map((sm: SubMask) => (sm.id === subMaskId ? { ...sm, ...updatedData } : sm)),
        })),
      }));
    },
    [setAdjustments],
  );

  const handleCancelAiTask = useCallback(
    async (taskId: string) => {
      try {
        await invoke(Invokes.CancelAiTask, { taskId });
      } catch (e) {
        console.error('Failed to cancel AI task:', e);
      } finally {
        unregisterAiTask(taskId);
      }
    },
    [unregisterAiTask],
  );

  const handleStampSource = useCallback(
    async (subMaskId: string, sourceVariant: number = 0) => {
      const { selectedImage, adjustments } = useEditorStore.getState();
      if (!selectedImage?.path) return;

      const patch = adjustments.aiPatches?.find((p: AiPatch) => p.subMasks.some((sm: SubMask) => sm.id === subMaskId));
      if (!patch || !isStampPatch(patch)) return;
      const previous = patch.subMasks.find((sm: SubMask) => sm.id === subMaskId)?.parameters;
      if (!sourceVariant && previous?.sourceX !== undefined && previous?.sourceY !== undefined) return;

      registerAiTask(patch.id, 'stamp');

      try {
        const picked = await findStampSource(patch, sourceVariant);
        const keepsSource = (sm: SubMask) =>
          sm.id === subMaskId &&
          sm.parameters?.sourceX === previous?.sourceX &&
          sm.parameters?.sourceY === previous?.sourceY;
        setAdjustments((prev: Partial<Adjustments>) => ({
          ...prev,
          aiPatches: prev.aiPatches?.map((p: AiPatch) =>
            p.id === patch.id
              ? {
                  ...p,
                  subMasks: p.subMasks.map((sm: SubMask) =>
                    keepsSource(sm)
                      ? { ...sm, parameters: { ...sm.parameters, sourceX: picked.x, sourceY: picked.y, sourceVariant } }
                      : sm,
                  ),
                }
              : p,
          ),
        }));
      } catch (err: any) {
        if (!String(err).includes('cancelled')) {
          toast.error(`Patch Generation Failed: ${err.message || String(err)}`);
        }
      } finally {
        unregisterAiTask(patch.id);
      }
    },
    [setAdjustments, registerAiTask, unregisterAiTask],
  );

  const updateContainers = useCallback(
    async (
      target: EditTarget,
      key: 'masks' | 'aiPatches',
      update: (containers: Array<Container>) => Array<Container>,
    ) => {
      const updated = (prev: Adjustments): Adjustments => {
        const containers = update(prev[key]);
        return containers === prev[key] ? prev : { ...prev, [key]: containers };
      };
      if (isTargetShown(target)) {
        setAdjustments(updated);
        return;
      }
      if (target.itemId) {
        editItemLook(target.itemId, updated);
        return;
      }
      const { path } = target;
      const { adjustments } = await invoke<{ adjustments: Adjustments | null }>(Invokes.LoadMetadata, { path });
      const next = adjustments && updated(adjustments);
      if (!next || next === adjustments) return;
      globalImageCache.delete(path);
      await invoke(Invokes.ApplyAdjustmentsToPaths, {
        paths: [path],
        adjustments: { [key]: next[key] },
        historyKind: 'edit',
      });
      await reloadAdjustmentsForPaths([path]);
    },
    [setAdjustments],
  );

  const handleGenerativeReplace = useCallback(
    async (patchId: string, prompt: string, mode: InpaintMode) => {
      const token = await getToken();
      const target = editTarget();
      if (!target) return;

      const { adjustments } = useEditorStore.getState();
      const patch: AiPatch | undefined = adjustments.aiPatches?.find((p: AiPatch) => p.id === patchId);
      if (!patch) return;

      const patchDefinition = { ...patch, prompt };

      registerAiTask(patchId, 'inpaint');

      try {
        const newPatchDataJson: any = await invoke(Invokes.InvokeGenerativeReplaseWithMaskDef, {
          currentAdjustments: adjustments,
          patchDefinition: patchDefinition,
          path: target.path,
          mode,
          token: token || null,
          taskId: patchId,
        });

        const name = mode !== 'generative' ? 'Inpaint' : prompt.trim();
        const result = { patchData: JSON.parse(newPatchDataJson), ...(name && { name }) };
        if (isTargetShown(target)) setEditor({ activeAiPatchContainerId: null, activeAiSubMaskId: null });
        await updateContainers(target, 'aiPatches', (patches) =>
          updateWhere(
            patches,
            (p) => p.id === patchId,
            (p) => ({ ...p, ...result }),
          ),
        );
        if (mode === 'generative') {
          useCloudStore.getState().fetchUsage();
        }
      } catch (err: any) {
        if (!String(err).includes('cancelled')) {
          toast.error(`AI Replace Failed: ${err}`);
        }
      } finally {
        unregisterAiTask(patchId);
      }
    },
    [updateContainers, getToken, registerAiTask, unregisterAiTask, setEditor],
  );

  const handleDeleteMaskContainer = useCallback(
    (containerId: string) => {
      const { activeMaskContainerId } = useEditorStore.getState();
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        masks: (prev.masks || []).filter((c) => c.id !== containerId),
      }));
      if (activeMaskContainerId === containerId) {
        setEditor({ activeMaskContainerId: null, activeMaskId: null });
      }
    },
    [setAdjustments, setEditor],
  );

  const handleDeleteAiPatch = useCallback(
    (patchId: string) => {
      const { activeAiPatchContainerId } = useEditorStore.getState();
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        aiPatches: (prev.aiPatches || []).filter((p) => p.id !== patchId),
      }));
      if (activeAiPatchContainerId === patchId) {
        setEditor({ activeAiPatchContainerId: null, activeAiSubMaskId: null });
      }
    },
    [setAdjustments, setEditor],
  );

  const handleToggleAiPatchVisibility = useCallback(
    (patchId: string) => {
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        aiPatches: (prev.aiPatches || []).map((p: AiPatch) => (p.id === patchId ? { ...p, visible: !p.visible } : p)),
      }));
    },
    [setAdjustments],
  );

  const generateMask = async (
    subMaskId: string,
    type: string,
    label: string,
    command: string,
    args: Record<string, unknown> = {},
    isCurrent: (subMask: SubMask) => boolean = () => true,
  ) => {
    const target = editTarget();
    if (!target) return;
    const { adjustments, patchesSentToBackend } = useEditorStore.getState();
    registerAiTask(subMaskId, type);

    try {
      const { noResult, ...result } = await invoke<Record<string, unknown>>(command, {
        jsAdjustments: unretouched(adjustments),
        path: target.path,
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        rotation: adjustments.rotation,
        taskId: subMaskId,
        ...args,
      });

      let isApplied = false;
      const matches = (sm: SubMask) => sm.id === subMaskId && isCurrent(sm);
      const withResult = (sm: SubMask): SubMask => {
        isApplied = true;
        const parameters = { ...sm.parameters, ...result, anchor: geometryAnchor(adjustments) };
        for (const key of Object.keys(args)) {
          if (sm.parameters?.[key] !== undefined) parameters[key] = sm.parameters[key];
        }
        return { ...sm, parameters };
      };
      patchesSentToBackend.delete(subMaskId);
      await updateContainers(target, containerKeyOf(adjustments, subMaskId), (containers) =>
        updateWhere(
          containers,
          (c) => c.subMasks.some(matches),
          (c) => ({ ...c, subMasks: updateWhere(c.subMasks, matches, withResult) }),
        ),
      );
      if (type === 'depth' && isTargetShown(target)) prepareClipMaps('depth');
      if (noResult && isApplied) toast.error(`${label} Failed: ${noResult}`);
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`${label} Failed: ${error}`);
      }
    } finally {
      unregisterAiTask(subMaskId);
    }
  };

  const handleGenerateAiMask = (subMaskId: string, startPoint: Coord, endPoint: Coord) =>
    generateMask(subMaskId, 'subject', 'AI Mask', Invokes.GenerateAiSubjectMask, {
      startPoint: [startPoint.x, startPoint.y],
      endPoint: [endPoint.x, endPoint.y],
      skipRefinement: containerKeyOf(useEditorStore.getState().adjustments, subMaskId) === 'aiPatches',
    });

  const handleGenerateAiDepthMask = (subMaskId: string, parameters: any) =>
    generateMask(subMaskId, 'depth', 'AI Depth Mask', 'generate_ai_depth_mask', {
      minDepth: parameters.minDepth ?? 20,
      maxDepth: parameters.maxDepth ?? 100,
      minFade: parameters.minFade ?? 15,
      maxFade: parameters.maxFade ?? 15,
      feather: parameters.feather ?? 10,
    });

  const handleGenerateAiForegroundMask = (subMaskId: string) =>
    generateMask(subMaskId, 'foreground', 'AI Foreground Mask', Invokes.GenerateAiForegroundMask);

  const handleGenerateAiSkyMask = (subMaskId: string) =>
    generateMask(subMaskId, 'sky', 'AI Sky Mask', Invokes.GenerateAiSkyMask);

  const handleGenerateAiTextMask = async (subMaskId: string, prompt: string) => {
    if (!prompt.trim()) return;
    await generateMask(subMaskId, 'text', 'AI Text Mask', Invokes.GenerateAiTextMask, { prompt: prompt.trim() });
  };

  const handleGenerateAiFaceMask = async (subMaskId: string, parts: Array<string>) => {
    if (parts.length === 0) return;
    await generateMask(
      subMaskId,
      'face',
      'AI Face Mask',
      Invokes.GenerateAiFaceMask,
      { parts },
      (sm) => sm.parameters?.parts?.join() === parts.join(),
    );
  };

  useEffect(() => {
    const { activeMaskId, activeAiSubMaskId, adjustments, selectedImage } = useEditorStore.getState();
    const activeSubMask =
      adjustments?.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === activeMaskId) ||
      adjustments?.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === activeAiSubMaskId);

    if (activeSubMask?.type === 'ai-subject' && selectedImage?.path) {
      invoke('precompute_ai_subject_mask', {
        jsAdjustments: unretouched(adjustments),
        path: selectedImage.path,
      }).catch((err) => console.error('Failed to precompute AI subject mask:', err));
    }
  }, [
    useEditorStore.getState().activeMaskId,
    useEditorStore.getState().activeAiSubMaskId,
    useEditorStore.getState().selectedImage?.path,
  ]);

  return {
    updateSubMask,
    handleGenerativeReplace,
    handleStampSource,
    handleDeleteMaskContainer,
    handleDeleteAiPatch,
    handleToggleAiPatchVisibility,
    handleGenerateAiMask,
    handleGenerateAiDepthMask,
    handleGenerateAiForegroundMask,
    handleGenerateAiSkyMask,
    handleGenerateAiTextMask,
    handleGenerateAiFaceMask,
    handleCancelAiTask,
  };
}
