import { useEffect, useRef } from 'react';
import { useDndContext } from '@dnd-kit/core';
import { getCurrentWebview, type DragDropEvent } from '@tauri-apps/api/webview';
import { getDevicePixelRatio } from '../../../utils/displayScale';
import { useUIStore } from '../../../store/useUIStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useNavigatorStore } from '../../../store/useNavigatorStore';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { copyFilesInto, isPathWithin } from '../../../utils/libraryOps';

let draggables: ReturnType<typeof useDndContext>['draggableNodes'] | null = null;

export const photoAtPoint = (x: number, y: number): string | null => {
  const hit = document.elementFromPoint(x, y);
  if (!hit || !draggables) return null;
  for (const entry of draggables.values()) {
    const data = entry?.data.current;
    if (data?.type === 'library-image' && entry?.node.current?.contains(hit)) return data.path as string;
  }
  return null;
};

const isLibraryFile = (path: string) => {
  const types = useSettingsStore.getState().supportedTypes;
  const extension = path.split('.').pop()?.toLowerCase() ?? '';
  return [...(types?.raw ?? []), ...(types?.nonRaw ?? []), ...(types?.video ?? []), ...(types?.audio ?? [])].includes(
    extension,
  );
};

const openFolder = () => {
  const folder = useLibraryStore.getState().currentFolderPath;
  if (!folder || folder.startsWith('Album: ')) return null;
  const root = useNavigatorStore.getState().roots?.find((entry) => entry.path && isPathWithin(folder, entry.path));
  return root && root.state !== 'online' ? null : folder;
};

const setDropFolder = (folder: string | null) => {
  if (useNavigatorStore.getState().fileDropFolder !== folder) useNavigatorStore.setState({ fileDropFolder: folder });
};

export default function LibraryFileDrop() {
  const { droppableContainers, draggableNodes } = useDndContext();
  const containers = useRef(droppableContainers);
  containers.current = droppableContainers;
  const isActive = useUIStore((state) => state.activeView === 'library');

  useEffect(() => {
    draggables = draggableNodes;
  }, [draggableNodes]);

  useEffect(() => {
    if (!isActive) return;
    let files: string[] = [];
    const folderAt = (x: number, y: number) => {
      const hit = document.elementFromPoint(x, y);
      if (!hit) return null;
      for (const container of containers.current.values()) {
        const data = container?.data.current;
        if (data?.type === 'folder' && !container?.disabled && container?.node.current?.contains(hit)) {
          return data.path as string;
        }
      }
      return hit.closest('[data-library-grid]') && !hit.closest('header') ? openFolder() : null;
    };
    const handleDrag = (event: DragDropEvent) => {
      if (event.type === 'leave') {
        setDropFolder(null);
        return;
      }
      if (event.type === 'enter') files = event.paths.filter(isLibraryFile);
      const ratio = getDevicePixelRatio();
      const folder = files.length > 0 ? folderAt(event.position.x / ratio, event.position.y / ratio) : null;
      setDropFolder(folder);
      if (event.type !== 'drop') return;
      setDropFolder(null);
      const dropped = event.paths.filter(isLibraryFile);
      if (folder && dropped.length > 0) void copyFilesInto(dropped, folder);
    };
    const unlisten = getCurrentWebview().onDragDropEvent(({ payload }) => handleDrag(payload));
    return () => {
      void unlisten.then((stop) => stop());
      setDropFolder(null);
    };
  }, [isActive]);

  return null;
}
