import { useCallback, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { useEditorStore } from '../store/useEditorStore';
import { useProcessStore } from '../store/useProcessStore';
import { useEditorActions } from './useEditorActions';
import { useCloudStore } from '../store/useCloudStore';
import { Adjustments, AiPatch, MaskContainer, Coord, isStampPatch } from '../utils/adjustments';
import { SubMask } from '../types/masks';
import { geometryAnchor } from '../utils/maskUtils';
import { Invokes } from '../types/invokes';
import { findStampSource, prepareClipMaps } from '../store/videoIntegration';

const unretouched = (adjustments: Adjustments) => ({
  ...adjustments,
  aiPatches: [],
  masks: [],
  lensBlurDepthMap: null,
  relightNormalMap: null,
  fogDepthMap: null,
  motionBlurDepthMap: null,
});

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
        ...(prev.skinTone?.subMasks?.some((sm: SubMask) => sm.id === subMaskId) && {
          skinTone: {
            ...prev.skinTone,
            subMasks: prev.skinTone.subMasks.map((sm: SubMask) =>
              sm.id === subMaskId ? { ...sm, ...updatedData } : sm,
            ),
          },
        }),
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
        setAdjustments((prev: Adjustments) => ({
          ...prev,
          aiPatches: (prev.aiPatches || []).map((p: AiPatch) =>
            p.id === taskId || p.subMasks.some((sm) => sm.id === taskId) ? { ...p, isLoading: false } : p,
          ),
        }));
      }
    },
    [unregisterAiTask, setAdjustments],
  );

  const handleStampSource = useCallback(
    async (subMaskId: string, sourceVariant: number = 0) => {
      const { selectedImage, adjustments } = useEditorStore.getState();
      if (!selectedImage?.path) return;

      const patch = adjustments.aiPatches?.find((p: AiPatch) => p.subMasks.some((sm: SubMask) => sm.id === subMaskId));
      if (!patch || !isStampPatch(patch)) return;
      const previous = patch.subMasks.find((sm: SubMask) => sm.id === subMaskId)?.parameters;
      if (!sourceVariant && previous?.sourceX !== undefined && previous?.sourceY !== undefined) return;

      const setLoading = (isLoading: boolean) =>
        setAdjustments((prev: Partial<Adjustments>) => ({
          ...prev,
          aiPatches: prev.aiPatches?.map((p: AiPatch) => (p.id === patch.id ? { ...p, isLoading } : p)),
        }));
      setLoading(true);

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
                  isLoading: false,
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
        setLoading(false);
      }
    },
    [setAdjustments],
  );

  const handleGenerativeReplace = useCallback(
    async (patchId: string, prompt: string, useFastInpaint: boolean) => {
      const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
      if (!selectedImage?.path) return;

      const patch: AiPatch | undefined = adjustments.aiPatches?.find((p: AiPatch) => p.id === patchId);
      if (!patch) return;

      const patchDefinition = { ...patch, prompt };
      const token = await getToken();

      registerAiTask(patchId, 'inpaint');
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        aiPatches: prev.aiPatches.map((p: AiPatch) => (p.id === patchId ? { ...p, isLoading: true, prompt } : p)),
      }));

      try {
        const newPatchDataJson: any = await invoke(Invokes.InvokeGenerativeReplaseWithMaskDef, {
          currentAdjustments: adjustments,
          patchDefinition: patchDefinition,
          path: selectedImage.path,
          useFastInpaint: useFastInpaint,
          token: token || null,
          taskId: patchId,
        });

        const newPatchData = JSON.parse(newPatchDataJson);
        patchesSentToBackend.delete(patchId);

        setAdjustments((prev: Adjustments) => ({
          ...prev,
          aiPatches: prev.aiPatches.map((p: AiPatch) =>
            p.id === patchId
              ? {
                  ...p,
                  patchData: newPatchData,
                  isLoading: false,
                  name: useFastInpaint ? 'Inpaint' : prompt && prompt.trim() ? prompt.trim() : p.name,
                }
              : p,
          ),
        }));
        setEditor({ activeAiPatchContainerId: null, activeAiSubMaskId: null });
        if (!useFastInpaint) {
          useCloudStore.getState().fetchUsage();
        }
      } catch (err: any) {
        if (!String(err).includes('cancelled')) {
          toast.error(`AI Replace Failed: ${err}`);
        }
        setAdjustments((prev: Adjustments) => ({
          ...prev,
          aiPatches: prev.aiPatches.map((p: AiPatch) => (p.id === patchId ? { ...p, isLoading: false } : p)),
        }));
      } finally {
        unregisterAiTask(patchId);
      }
    },
    [setAdjustments, getToken, registerAiTask, unregisterAiTask, setEditor],
  );

  const handleQuickErase = useCallback(
    async (subMaskId: string | null, startPoint: Coord, endPoint: Coord) => {
      const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
      if (!selectedImage?.path) return;
      const token = await getToken();

      const patchId = adjustments.aiPatches?.find((p: AiPatch) =>
        p.subMasks.some((sm: SubMask) => sm.id === subMaskId),
      )?.id;
      if (!patchId) return;

      registerAiTask(patchId, 'inpaint');
      setAdjustments((prev: Partial<Adjustments>) => ({
        ...prev,
        aiPatches: prev.aiPatches?.map((p: AiPatch) => (p.id === patchId ? { ...p, isLoading: true } : p)),
      }));

      try {
        const newMaskParams: any = await invoke(Invokes.GenerateAiSubjectMask, {
          jsAdjustments: unretouched(adjustments),
          endPoint: [endPoint.x, endPoint.y],
          flipHorizontal: adjustments.flipHorizontal,
          flipVertical: adjustments.flipVertical,
          orientationSteps: adjustments.orientationSteps,
          path: selectedImage.path,
          rotation: adjustments.rotation,
          startPoint: [startPoint.x, startPoint.y],
          skipRefinement: true,
          taskId: patchId,
        });

        const subMaskToUpdate = adjustments.aiPatches
          ?.find((p: AiPatch) => p.id === patchId)
          ?.subMasks.find((sm: SubMask) => sm.id === subMaskId);
        const finalSubMaskParams: any = {
          ...subMaskToUpdate?.parameters,
          ...newMaskParams,
          anchor: geometryAnchor(adjustments),
        };
        const updatedAdjustmentsForBackend = {
          ...adjustments,
          aiPatches: adjustments.aiPatches.map((p: AiPatch) =>
            p.id === patchId
              ? {
                  ...p,
                  subMasks: p.subMasks.map((sm: SubMask) =>
                    sm.id === subMaskId ? { ...sm, parameters: finalSubMaskParams } : sm,
                  ),
                }
              : p,
          ),
        };

        const patchDefinitionForBackend = updatedAdjustmentsForBackend.aiPatches.find((p: AiPatch) => p.id === patchId);
        const newPatchDataJson: any = await invoke(Invokes.InvokeGenerativeReplaseWithMaskDef, {
          currentAdjustments: updatedAdjustmentsForBackend,
          patchDefinition: { ...patchDefinitionForBackend, prompt: '' },
          path: selectedImage.path,
          useFastInpaint: true,
          token: token || null,
          taskId: patchId,
        });

        const newPatchData = JSON.parse(newPatchDataJson);
        patchesSentToBackend.delete(patchId);

        setAdjustments((prev: Partial<Adjustments>) => ({
          ...prev,
          aiPatches: prev.aiPatches?.map((p: AiPatch) =>
            p.id === patchId
              ? {
                  ...p,
                  patchData: newPatchData,
                  isLoading: false,
                  subMasks: p.subMasks.map((sm: SubMask) =>
                    sm.id === subMaskId ? { ...sm, parameters: finalSubMaskParams } : sm,
                  ),
                }
              : p,
          ),
        }));
        setEditor({ activeAiPatchContainerId: null, activeAiSubMaskId: null });
      } catch (err: any) {
        if (!String(err).includes('cancelled')) {
          toast.error(`Quick Erase Failed: ${err.message || String(err)}`);
        }
        setAdjustments((prev: Partial<Adjustments>) => ({
          ...prev,
          aiPatches: prev.aiPatches?.map((p: AiPatch) => (p.id === patchId ? { ...p, isLoading: false } : p)),
        }));
      } finally {
        unregisterAiTask(patchId);
      }
    },
    [setAdjustments, getToken, registerAiTask, unregisterAiTask, setEditor],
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

  const handleGenerateAiMask = async (subMaskId: string, startPoint: Coord, endPoint: Coord) => {
    const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
    if (!selectedImage?.path) return;
    registerAiTask(subMaskId, 'subject');

    try {
      const isInpaintMask = !!adjustments.aiPatches?.some((p: AiPatch) =>
        p.subMasks.some((sm: SubMask) => sm.id === subMaskId),
      );
      const newParameters = await invoke<Record<string, unknown>>(Invokes.GenerateAiSubjectMask, {
        jsAdjustments: unretouched(adjustments),
        endPoint: [endPoint.x, endPoint.y],
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        path: selectedImage.path,
        rotation: adjustments.rotation,
        startPoint: [startPoint.x, startPoint.y],
        skipRefinement: isInpaintMask,
        taskId: subMaskId,
      });

      const subMask =
        adjustments.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === subMaskId) ||
        adjustments.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === subMaskId);

      const mergedParameters = {
        ...(subMask?.parameters || {}),
        ...newParameters,
        anchor: geometryAnchor(adjustments),
      };
      patchesSentToBackend.delete(subMaskId);
      updateSubMask(subMaskId, { parameters: mergedParameters });
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`AI Mask Failed: ${error}`);
      }
    } finally {
      unregisterAiTask(subMaskId);
    }
  };

  const handleGenerateAiDepthMask = async (subMaskId: string, parameters: any) => {
    const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
    if (!selectedImage?.path) return;
    registerAiTask(subMaskId, 'depth');

    try {
      const newParameters = await invoke<Record<string, unknown>>('generate_ai_depth_mask', {
        jsAdjustments: unretouched(adjustments),
        path: selectedImage.path,
        minDepth: parameters.minDepth ?? 20,
        maxDepth: parameters.maxDepth ?? 100,
        minFade: parameters.minFade ?? 15,
        maxFade: parameters.maxFade ?? 15,
        feather: parameters.feather ?? 10,
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        rotation: adjustments.rotation,
        taskId: subMaskId,
      });

      const subMask =
        adjustments.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === subMaskId) ||
        adjustments.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === subMaskId);

      const mergedParameters = {
        ...(subMask?.parameters || {}),
        ...newParameters,
        anchor: geometryAnchor(adjustments),
      };
      patchesSentToBackend.delete(subMaskId);
      updateSubMask(subMaskId, { parameters: mergedParameters });
      prepareClipMaps('depth');
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`AI Depth Mask Failed: ${error}`);
      }
    } finally {
      unregisterAiTask(subMaskId);
    }
  };

  const handleGenerateAiForegroundMask = async (subMaskId: string) => {
    const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
    if (!selectedImage?.path) return;
    registerAiTask(subMaskId, 'foreground');

    try {
      const { noResult, ...newParameters } = await invoke<Record<string, unknown>>(Invokes.GenerateAiForegroundMask, {
        jsAdjustments: unretouched(adjustments),
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        rotation: adjustments.rotation,
        taskId: subMaskId,
      });

      const subMask =
        adjustments.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === subMaskId) ||
        adjustments.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === subMaskId);

      const mergedParameters = {
        ...(subMask?.parameters || {}),
        ...newParameters,
        anchor: geometryAnchor(adjustments),
      };
      patchesSentToBackend.delete(subMaskId);
      updateSubMask(subMaskId, { parameters: mergedParameters });
      if (noResult) toast.error(`AI Foreground Mask Failed: ${noResult}`);
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`AI Foreground Mask Failed: ${error}`);
      }
    } finally {
      unregisterAiTask(subMaskId);
    }
  };

  const handleGenerateAiSkyMask = async (subMaskId: string) => {
    const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
    if (!selectedImage?.path) return;
    registerAiTask(subMaskId, 'sky');

    try {
      const { noResult, ...newParameters } = await invoke<Record<string, unknown>>(Invokes.GenerateAiSkyMask, {
        jsAdjustments: unretouched(adjustments),
        path: selectedImage.path,
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        rotation: adjustments.rotation,
        taskId: subMaskId,
      });

      const subMask =
        adjustments.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === subMaskId) ||
        adjustments.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === subMaskId);

      const mergedParameters = {
        ...(subMask?.parameters || {}),
        ...newParameters,
        anchor: geometryAnchor(adjustments),
      };
      patchesSentToBackend.delete(subMaskId);
      updateSubMask(subMaskId, { parameters: mergedParameters });
      if (noResult) toast.error(`AI Sky Mask Failed: ${noResult}`);
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`AI Sky Mask Failed: ${error}`);
      }
    } finally {
      unregisterAiTask(subMaskId);
    }
  };

  const handleGenerateAiTextMask = async (subMaskId: string, prompt: string) => {
    const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
    if (!selectedImage?.path || !prompt.trim()) return;
    registerAiTask(subMaskId, 'text');

    try {
      const { noResult, ...newParameters } = await invoke<Record<string, unknown>>(Invokes.GenerateAiTextMask, {
        jsAdjustments: unretouched(adjustments),
        path: selectedImage.path,
        prompt: prompt.trim(),
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        rotation: adjustments.rotation,
        taskId: subMaskId,
      });

      const subMask =
        adjustments.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === subMaskId) ||
        adjustments.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === subMaskId);

      const mergedParameters = {
        ...(subMask?.parameters || {}),
        ...newParameters,
        anchor: geometryAnchor(adjustments),
      };
      patchesSentToBackend.delete(subMaskId);
      updateSubMask(subMaskId, { parameters: mergedParameters });
      if (noResult) toast.error(`AI Text Mask Failed: ${noResult}`);
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`AI Text Mask Failed: ${error}`);
      }
    } finally {
      unregisterAiTask(subMaskId);
    }
  };

  /** Generates a skin mask, for a mask of the Masks panel or for the Skin Tone tool. */
  const handleGenerateAiSkinMask = async (subMaskId: string): Promise<boolean> => {
    const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
    if (!selectedImage?.path) return false;
    registerAiTask(subMaskId, 'skin');

    try {
      const { noResult, ...newParameters } = await invoke<Record<string, unknown>>(Invokes.GenerateAiSkinMask, {
        jsAdjustments: unretouched(adjustments),
        path: selectedImage.path,
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        rotation: adjustments.rotation,
        taskId: subMaskId,
      });

      const latest = useEditorStore.getState().adjustments;
      if (useEditorStore.getState().selectedImage?.path !== selectedImage.path) return false;
      const subMask = [
        ...(latest.masks || []).flatMap((m: MaskContainer) => m.subMasks),
        ...(latest.aiPatches || []).flatMap((p: AiPatch) => p.subMasks),
        ...(latest.skinTone?.subMasks || []),
      ].find((sm: SubMask) => sm.id === subMaskId);
      if (!subMask) return false;

      patchesSentToBackend.delete(subMaskId);
      updateSubMask(subMaskId, { parameters: { ...(subMask.parameters || {}), ...newParameters } });
      if (noResult) {
        toast.error(`AI Skin Mask Failed: ${noResult}`);
        return false;
      }
      return true;
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`AI Skin Mask Failed: ${error}`);
      }
      return false;
    } finally {
      unregisterAiTask(subMaskId);
    }
  };

  const handleGenerateAiFaceMask = async (subMaskId: string, parts: Array<string>) => {
    const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
    if (!selectedImage?.path || parts.length === 0) return;
    registerAiTask(subMaskId, 'face');

    try {
      const { noResult, ...newParameters } = await invoke<Record<string, unknown>>(Invokes.GenerateAiFaceMask, {
        jsAdjustments: unretouched(adjustments),
        path: selectedImage.path,
        parts,
        flipHorizontal: adjustments.flipHorizontal,
        flipVertical: adjustments.flipVertical,
        orientationSteps: adjustments.orientationSteps,
        rotation: adjustments.rotation,
        taskId: subMaskId,
      });

      const latest = useEditorStore.getState().adjustments;
      const subMask =
        latest.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === subMaskId) ||
        latest.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === subMaskId);
      if (subMask?.parameters?.parts?.join() !== parts.join()) return;

      const mergedParameters = { ...subMask.parameters, ...newParameters, anchor: geometryAnchor(adjustments) };
      patchesSentToBackend.delete(subMaskId);
      updateSubMask(subMaskId, { parameters: mergedParameters });
      if (noResult) toast.error(`AI Face Mask Failed: ${noResult}`);
    } catch (error) {
      if (!String(error).includes('cancelled')) {
        toast.error(`AI Face Mask Failed: ${error}`);
      }
    } finally {
      unregisterAiTask(subMaskId);
    }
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
    handleQuickErase,
    handleDeleteMaskContainer,
    handleDeleteAiPatch,
    handleToggleAiPatchVisibility,
    handleGenerateAiMask,
    handleGenerateAiDepthMask,
    handleGenerateAiForegroundMask,
    handleGenerateAiSkyMask,
    handleGenerateAiTextMask,
    handleGenerateAiFaceMask,
    handleGenerateAiSkinMask,
    handleCancelAiTask,
  };
}
