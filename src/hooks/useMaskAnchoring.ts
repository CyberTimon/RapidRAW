import { useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useEditorStore } from '../store/useEditorStore';
import { Adjustments, AiPatch, MaskContainer, RelightLight } from '../utils/adjustments';
import { SubMask } from '../types/masks';
import { Invokes } from '../types/invokes';
import { boxInputs, boxKey, geometryAnchor, geometryKey, isBitmapSubMask, SubjectBox } from '../utils/maskUtils';

const REANCHOR_DELAY_MS = 80;

const findContainer = (adjustments: Adjustments, id: string | null) =>
  [...(adjustments.masks || []), ...(adjustments.aiPatches || [])].find(
    (candidate: MaskContainer | AiPatch) => candidate.id === id,
  );

export function useMaskAnchoring(isMasking: boolean, isAiEditing: boolean) {
  const containerId = useEditorStore((state) =>
    isMasking ? state.activeMaskContainerId : isAiEditing ? state.activeAiPatchContainerId : null,
  );
  const geometry = useEditorStore((state) => geometryKey(state.adjustments));
  const anchors = useEditorStore((state) =>
    JSON.stringify(
      findContainer(state.adjustments, containerId)?.subMasks.map((subMask: SubMask) => subMask.parameters?.anchor),
    ),
  );
  const isReady = useEditorStore((state) => !!state.selectedImage?.isReady);
  const isRelightPickerActive = useEditorStore((state) => state.isRelightPickerActive);
  const lightAnchors = useEditorStore((state) =>
    JSON.stringify((state.adjustments.relightLights || []).map((light: RelightLight) => light.anchor)),
  );

  useEffect(() => {
    if (!containerId || !isReady) return;
    let isCurrent = true;
    const timer = setTimeout(async () => {
      const { adjustments } = useEditorStore.getState();
      const sent = findContainer(adjustments, containerId)?.subMasks.filter(
        (subMask: SubMask) => !isBitmapSubMask(subMask),
      );
      if (!sent?.length) return;
      const moved = await invoke<Array<SubMask> | null>(Invokes.ReanchorSubMasks, {
        subMasks: sent,
        jsAdjustments: geometryAnchor(adjustments),
      }).catch(() => null);
      if (!moved || !isCurrent) return;
      const updates = new Map(
        moved.map((subMask, index) => [subMask.id, [sent[index].parameters, subMask.parameters]]),
      );
      const settle = <T extends MaskContainer | AiPatch>(candidate: T): T =>
        candidate.id === containerId
          ? {
              ...candidate,
              subMasks: candidate.subMasks.map((subMask: SubMask) => {
                const [before, after] = updates.get(subMask.id) ?? [];
                return before && subMask.parameters === before ? { ...subMask, parameters: after } : subMask;
              }),
            }
          : candidate;
      useEditorStore.getState().setEditor((state) => ({
        adjustments: {
          ...state.adjustments,
          masks: (state.adjustments.masks || []).map(settle),
          aiPatches: (state.adjustments.aiPatches || []).map(settle),
        },
      }));
    }, REANCHOR_DELAY_MS);
    return () => {
      isCurrent = false;
      clearTimeout(timer);
    };
  }, [containerId, geometry, anchors, isReady]);

  useEffect(() => {
    if (!containerId || !isReady) return;
    let isCurrent = true;
    const timer = setTimeout(async () => {
      const { adjustments } = useEditorStore.getState();
      const boxed = (findContainer(adjustments, containerId)?.subMasks || []).filter(
        (subMask: SubMask) => isBitmapSubMask(subMask) && subMask.parameters?.startX !== undefined,
      );
      const boxes = boxed.length
        ? await invoke<Array<SubjectBox | null> | null>(Invokes.AnchoredBoxes, {
            subMasks: boxed.map(boxInputs),
            jsAdjustments: geometryAnchor(adjustments),
          }).catch(() => null)
        : [];
      if (!boxes || !isCurrent) return;
      useEditorStore.getState().setEditor({
        shownBoxes: Object.fromEntries(
          boxed.flatMap((subMask: SubMask, index: number) => {
            const box = boxes[index];
            return box ? [[subMask.id, { from: boxKey(subMask.parameters), box }]] : [];
          }),
        ),
      });
    }, REANCHOR_DELAY_MS);
    return () => {
      isCurrent = false;
      clearTimeout(timer);
    };
  }, [containerId, geometry, anchors, isReady]);

  useEffect(() => {
    if (!isRelightPickerActive || !isReady) return;
    let isCurrent = true;
    const timer = setTimeout(async () => {
      const { adjustments } = useEditorStore.getState();
      const sent: Array<RelightLight> = adjustments.relightLights || [];
      if (!sent.length) return;
      const moved = await invoke<Array<RelightLight> | null>(Invokes.ReanchorRelightLights, {
        lights: sent,
        jsAdjustments: geometryAnchor(adjustments),
      }).catch(() => null);
      if (!moved || !isCurrent) return;
      const updates = new Map(moved.map((light, index) => [light.id, [sent[index], light] as const]));
      useEditorStore.getState().setEditor((state) => ({
        adjustments: {
          ...state.adjustments,
          relightLights: (state.adjustments.relightLights || []).map((light: RelightLight) => {
            const update = updates.get(light.id);
            return update && light === update[0] ? update[1] : light;
          }),
        },
      }));
    }, REANCHOR_DELAY_MS);
    return () => {
      isCurrent = false;
      clearTimeout(timer);
    };
  }, [isRelightPickerActive, geometry, lightAnchors, isReady]);
}
