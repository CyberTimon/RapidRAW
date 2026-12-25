import { useEditorStore } from '../store/useEditorStore';
import type { AiPatch, MaskContainer } from './adjustments';
import type { SubMask } from '../types/masks';

export const DEPTH_SETTINGS = ['minDepth', 'maxDepth', 'minFade', 'maxFade', 'feather'] as const;

export function mergeAiMaskResult(
  subMaskId: string,
  requestedPath: string,
  newParameters: Record<string, unknown>,
  updateSubMask: (subMaskId: string, updatedData: Partial<SubMask>) => void,
  accepts: (current: SubMask) => boolean = () => true,
  keepLatest: readonly string[] = [],
): boolean {
  const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
  if (selectedImage?.path !== requestedPath) return false;
  const subMask =
    adjustments.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === subMaskId) ||
    adjustments.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === subMaskId);
  if (!subMask || !accepts(subMask)) return false;
  patchesSentToBackend.delete(subMaskId);
  const merged = { ...subMask.parameters, ...newParameters };
  for (const key of keepLatest) {
    if (subMask.parameters?.[key] !== undefined) merged[key] = subMask.parameters[key];
  }
  updateSubMask(subMaskId, { parameters: merged });
  return true;
}
