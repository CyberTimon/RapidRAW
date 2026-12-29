import { useProcessStore } from '../store/useProcessStore';

export function useAspectRatioMap(enabled: boolean) {
  const ratioMap = useProcessStore((state) => state.thumbnailRatios);
  const ratioMapVersion = useProcessStore((state) => (enabled ? state.thumbnailRatiosVersion : 0));
  return { ratioMap, ratioMapVersion };
}
