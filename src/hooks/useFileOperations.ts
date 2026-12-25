import { useCallback } from 'react';
import i18n from 'i18next';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import { useLibraryStore } from '../store/useLibraryStore';
import { useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import {
  canOpenInEditor,
  followProjectCopy,
  followProjectDelete,
  followProjectMove,
  followProjectRename,
  photoEditorImage,
} from '../store/videoIntegration';
import { JobKind, useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { ImageFlag } from '../types/library';
import { Invokes } from '../types/invokes';
import { Status } from '../types/export';
import { computeSortedLibrary } from './useSortedLibrary';

export const confirmPermanentDelete = (message: string, remove: () => Promise<unknown>) =>
  useUIStore.getState().setUI({
    confirmModalState: {
      confirmOnEnter: false,
      confirmText: i18n.t('library.delete.deletePermanently'),
      confirmVariant: 'destructive',
      isOpen: true,
      message,
      onConfirm: () => void remove(),
      title: i18n.t('library.delete.trashFailedTitle'),
    },
  });

export const transferFiles = (kind: JobKind.Copy | JobKind.Move, sourcePaths: string[], destinationFolder: string) =>
  useProcessStore
    .getState()
    .runJob(kind, { progress: { total: sourcePaths.length }, detail: destinationFolder }, () =>
      kind === JobKind.Copy
        ? followProjectCopy(sourcePaths, () => invoke(Invokes.CopyFiles, { sourcePaths, destinationFolder }))
        : followProjectMove(sourcePaths, () =>
            invoke<Record<string, string>>(Invokes.MoveFiles, { sourcePaths, destinationFolder }),
          ),
    );

export function useFileOperations(
  refreshImageList: () => Promise<void>,
  refreshAllFolderTrees: () => Promise<void>,
  handleImageSelect: (path: string, openInEditor?: boolean) => void,
  handleBackToLibrary: () => void,
  sortedImageList: any[],
) {
  const { t } = useTranslation();

  const getParentDir = (filePath: string): string => {
    const separator = filePath.includes('/') ? '/' : '\\';
    const lastSeparatorIndex = filePath.lastIndexOf(separator);
    if (lastSeparatorIndex === -1) return '';
    return filePath.substring(0, lastSeparatorIndex);
  };

  const executeDelete = useCallback(
    async (pathsToDelete: Array<string>, options = { includeAssociated: false }) => {
      if (!pathsToDelete || pathsToDelete.length === 0) return;

      const { libraryActivePath, setLibrary } = useLibraryStore.getState();
      const selectedImage = photoEditorImage();
      const { activeView } = useUIStore.getState(); // <-- Check active view

      // Determine the active path based on the current view
      const activePath = selectedImage && activeView === 'editor' ? selectedImage.path : libraryActivePath;

      const selectAfterDelete = (deletedPaths: Array<string>, keptPaths: Array<string> = []) => {
        if (deletedPaths.length === 0) return;
        let nextImagePath: string | null = null;
        // Deleting an image also deletes its virtual copies.
        const isDeleted = (path: string) => deletedPaths.includes(path) || deletedPaths.includes(path.split('?vc=')[0]);
        const shownPaths = new Set(
          computeSortedLibrary(useLibraryStore.getState(), useSettingsStore.getState()).map((image) => image.path),
        );
        const isNextCandidate = (path: string) =>
          !isDeleted(path) && shownPaths.has(path) && (activeView !== 'editor' || canOpenInEditor(path));

        if (activePath) {
          const physicalPath = activePath.split('?vc=')[0];
          const isActiveImageDeleted = deletedPaths.some((p) => p === activePath || p === physicalPath);

          if (isActiveImageDeleted) {
            const currentIndex = sortedImageList.findIndex((img) => img.path === activePath);
            if (currentIndex !== -1) {
              const nextCandidate = sortedImageList.slice(currentIndex + 1).find((img) => isNextCandidate(img.path));

              if (nextCandidate) {
                nextImagePath = nextCandidate.path;
              } else {
                const prevCandidate = sortedImageList
                  .slice(0, currentIndex)
                  .reverse()
                  .find((img) => isNextCandidate(img.path));

                if (prevCandidate) {
                  nextImagePath = prevCandidate.path;
                }
              }
            }
          } else {
            nextImagePath = activePath;
          }
        }

        if (selectedImage && activeView === 'editor') {
          const physicalPath = selectedImage.path.split('?vc=')[0];
          const isFileBeingEditedDeleted = deletedPaths.some((p) => p === selectedImage.path || p === physicalPath);

          if (isFileBeingEditedDeleted) {
            if (nextImagePath) {
              handleImageSelect(nextImagePath);
            } else {
              handleBackToLibrary();
            }
          }
        } else {
          if (keptPaths.length > 0) {
            setLibrary({ multiSelectedPaths: keptPaths, libraryActivePath: keptPaths[0] });
          } else if (nextImagePath) {
            setLibrary({ multiSelectedPaths: [nextImagePath], libraryActivePath: nextImagePath });
          } else {
            setLibrary({ multiSelectedPaths: [], libraryActivePath: null });
          }

          if (selectedImage) {
            const physicalPath = selectedImage.path.split('?vc=')[0];
            if (deletedPaths.some((p) => p === selectedImage.path || p === physicalPath)) {
              useEditorStore.getState().setEditor({ selectedImage: null });
            }
          }
        }
      };

      try {
        const command = options.includeAssociated ? 'delete_files_with_associated' : 'delete_files_from_disk';
        let notTrashed: string[] = [];
        await followProjectDelete(
          pathsToDelete,
          async () => {
            notTrashed = await invoke<string[]>(command, { paths: pathsToDelete, permanently: false });
          },
          () => pathsToDelete.filter((path) => !notTrashed.includes(path)),
        );
        await refreshImageList();
        selectAfterDelete(
          pathsToDelete.filter((path) => !notTrashed.includes(path)),
          notTrashed,
        );

        if (notTrashed.length > 0) {
          confirmPermanentDelete(t('library.delete.trashFailedMessage', { count: notTrashed.length }), async () => {
            try {
              await followProjectDelete(notTrashed, () => invoke(command, { paths: notTrashed, permanently: true }));
              await refreshImageList();
              selectAfterDelete(pathsToDelete);
            } catch (err) {
              console.error('Failed to delete files:', err);
              toast.error(`Failed to delete files: ${err}`);
              await refreshImageList();
            }
          });
        }
      } catch (err) {
        console.error('Failed to delete files:', err);
        toast.error(`Failed to delete files: ${err}`);
      }
    },
    [refreshImageList, handleBackToLibrary, sortedImageList, handleImageSelect, t],
  );

  const handleDeleteSelected = useCallback(() => {
    const { multiSelectedPaths, imageList } = useLibraryStore.getState();
    const { setUI } = useUIStore.getState();

    const pathsToDelete = multiSelectedPaths;
    if (pathsToDelete.length === 0) {
      return;
    }

    const isSingle = pathsToDelete.length === 1;

    const selectionHasVirtualCopies =
      isSingle &&
      !pathsToDelete[0].includes('?vc=') &&
      imageList.some((image) => image.path.startsWith(`${pathsToDelete[0]}?vc=`));

    let modalTitle = 'Confirm Delete';
    let modalMessage: string;
    let confirmText: string;

    if (selectionHasVirtualCopies) {
      modalTitle = 'Delete Image and All Virtual Copies?';
      modalMessage = t('library.delete.messageVirtualCopies');
      confirmText = 'Delete All';
    } else {
      modalMessage = t('library.delete.message', { count: pathsToDelete.length });
      confirmText = 'Delete Selected Only';
    }

    setUI({
      confirmModalState: {
        confirmText,
        confirmVariant: 'destructive',
        isOpen: true,
        message: modalMessage,
        onConfirm: () => executeDelete(pathsToDelete, { includeAssociated: false }),
        title: modalTitle,
      },
    });
  }, [executeDelete, t]);

  const handleDeleteRejected = useCallback(() => {
    const { imageList } = useLibraryStore.getState();
    const rejectedPaths = imageList.filter((image) => image.flag === ImageFlag.Reject).map((image) => image.path);

    if (rejectedPaths.length === 0) {
      toast.info(t('library.reject.noneToDelete'));
      return;
    }

    const rejectedSet = new Set(rejectedPaths);
    const affectedCopyCount = imageList.filter(
      (image) =>
        image.path.includes('?vc=') && !rejectedSet.has(image.path) && rejectedSet.has(image.path.split('?vc=')[0]),
    ).length;
    const deleteMessage = t('library.reject.deleteMessage', { count: rejectedPaths.length });

    useUIStore.getState().setUI({
      confirmModalState: {
        confirmText: t('library.reject.deleteConfirm'),
        confirmVariant: 'destructive',
        isOpen: true,
        message:
          affectedCopyCount > 0
            ? `${deleteMessage}\n\n${t('library.reject.virtualCopiesWarning', { count: affectedCopyCount })}`
            : deleteMessage,
        onConfirm: () => executeDelete(rejectedPaths, { includeAssociated: false }),
        title: t('library.reject.deleteTitle'),
      },
    });
  }, [executeDelete, t]);

  const handleCreateFolder = useCallback(
    async (folderName: string) => {
      const { folderActionTarget } = useUIStore.getState();

      if (folderName && folderName.trim() !== '' && folderActionTarget) {
        try {
          await invoke(Invokes.CreateFolder, { path: `${folderActionTarget}/${folderName.trim()}` });
          await refreshAllFolderTrees();
        } catch (err) {
          toast.error(`Failed to create folder: ${err}`);
        }
      }
    },
    [refreshAllFolderTrees],
  );

  const handleRenameFolder = useCallback(
    async (newName: string) => {
      const { folderActionTarget } = useUIStore.getState();
      const { rootPaths, currentFolderPath, setLibrary } = useLibraryStore.getState();
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();

      if (newName && newName.trim() !== '' && folderActionTarget) {
        try {
          const oldPath = folderActionTarget;
          const trimmedNewName = newName.trim();
          const parentDir = getParentDir(oldPath);
          const separator = oldPath.includes('/') ? '/' : '\\';
          const newPath = parentDir ? `${parentDir}${separator}${trimmedNewName}` : trimmedNewName;

          await followProjectRename([oldPath], async () => {
            await invoke(Invokes.RenameFolder, { path: oldPath, newName: trimmedNewName });
            return [newPath];
          });

          const isInRenamedFolder = (p: string) =>
            p === oldPath || p.startsWith(`${oldPath}/`) || p.startsWith(`${oldPath}\\`);
          const renamePath = (p: string) => (isInRenamedFolder(p) ? newPath + p.slice(oldPath.length) : p);

          const newAppSettings = { ...appSettings } as any;
          let settingsChanged = false;

          if (rootPaths.some(isInRenamedFolder)) {
            const newRoots = rootPaths.map(renamePath);
            setLibrary({ rootPaths: newRoots });
            newAppSettings.rootFolders = newRoots;
            settingsChanged = true;
          }
          if (currentFolderPath && isInRenamedFolder(currentFolderPath)) {
            setLibrary({ currentFolderPath: renamePath(currentFolderPath) });
          } else if (
            currentFolderPath &&
            (oldPath.startsWith(`${currentFolderPath}/`) || oldPath.startsWith(`${currentFolderPath}\\`))
          ) {
            await refreshImageList();
          }

          const currentPins = appSettings?.pinnedFolders || [];
          if (currentPins.some(isInRenamedFolder)) {
            const newPins = currentPins.map(renamePath).sort((a: string, b: string) => a.localeCompare(b));
            newAppSettings.pinnedFolders = newPins;
            settingsChanged = true;
          }

          if (settingsChanged) {
            handleSettingsChange(newAppSettings);
          }

          await refreshAllFolderTrees();
        } catch (err) {
          toast.error(`Failed to rename folder: ${err}`);
        }
      }
    },
    [refreshAllFolderTrees, refreshImageList],
  );

  const handleSaveRename = useCallback(
    async (nameTemplate: string) => {
      const { renameTargetPaths, activeView, setUI } = useUIStore.getState();
      const { selectedImage } = useEditorStore.getState();
      const { libraryActivePath, setLibrary } = useLibraryStore.getState();

      if (renameTargetPaths.length > 0 && nameTemplate) {
        try {
          const newPaths = await followProjectRename(renameTargetPaths, () =>
            invoke<Array<string>>(Invokes.RenameFiles, { nameTemplate, paths: renameTargetPaths }),
          );

          await refreshImageList();

          if (selectedImage && renameTargetPaths.includes(selectedImage.path)) {
            const oldPathIndex = renameTargetPaths.indexOf(selectedImage.path);
            if (newPaths[oldPathIndex]) {
              handleImageSelect(newPaths[oldPathIndex], activeView === 'editor');
            } else if (activeView === 'editor') {
              handleBackToLibrary();
            }
          }

          if (libraryActivePath && renameTargetPaths.includes(libraryActivePath)) {
            const oldPathIndex = renameTargetPaths.indexOf(libraryActivePath);
            if (newPaths[oldPathIndex]) {
              setLibrary({ libraryActivePath: newPaths[oldPathIndex] });
            } else {
              setLibrary({ libraryActivePath: null });
            }
          }

          setLibrary({ multiSelectedPaths: newPaths });
        } catch (err) {
          toast.error(`Failed to rename files: ${err}`);
        }
      }
      setUI({ renameTargetPaths: [] });
    },
    [refreshImageList, handleImageSelect, handleBackToLibrary],
  );

  const handleRenameFiles = useCallback((paths: Array<string>) => {
    if (paths && paths.length > 0) {
      useUIStore.getState().setUI({ renameTargetPaths: paths, isRenameFileModalOpen: true });
    }
  }, []);

  const startImportFiles = useCallback(async (sourcePaths: string[], destinationFolder: string, settings: any) => {
    if (sourcePaths.length === 0 || !destinationFolder) return;

    useProcessStore.getState().setImportState({ destination: destinationFolder });
    try {
      await invoke(Invokes.ImportFiles, { destinationFolder, settings, sourcePaths });
    } catch (err) {
      console.error('Failed to start import:', err);
      useProcessStore
        .getState()
        .setImportState({ status: Status.Error, errorMessage: `Failed to start import: ${err}` });
    }
  }, []);

  const handleStartImport = useCallback(
    async (settings: any) => {
      const { importTargetFolder, importSourcePaths } = useUIStore.getState();
      if (!importTargetFolder) return;
      await startImportFiles(importSourcePaths, importTargetFolder, settings);
    },
    [startImportFiles],
  );

  const handleImportClick = useCallback(
    async (targetPath: string) => {
      const { supportedTypes, osPlatform } = useSettingsStore.getState();
      const { setUI } = useUIStore.getState();
      const isAndroid = osPlatform === 'android';

      try {
        const nonRaw = supportedTypes?.nonRaw || [];
        const raw = supportedTypes?.raw || [];
        const video = isAndroid ? [] : supportedTypes?.video || [];

        const expandExtensions = (exts: string[]) => {
          return Array.from(new Set(exts.flatMap((ext) => [ext.toLowerCase(), ext.toUpperCase()])));
        };

        const processedNonRaw = expandExtensions(nonRaw);
        const processedRaw = expandExtensions(raw);
        const processedVideo = expandExtensions(video);
        const allImageExtensions = [...processedNonRaw, ...processedRaw];
        const allExtensions = [...allImageExtensions, ...processedVideo];

        const typeFilters = isAndroid
          ? []
          : [
              { name: 'All Supported Files', extensions: allExtensions },
              { name: 'All Supported Images', extensions: allImageExtensions },
              { name: 'RAW Images', extensions: processedRaw },
              { name: 'Standard Images (JPEG, PNG, etc.)', extensions: processedNonRaw },
              { name: 'Videos', extensions: processedVideo },
              { name: 'All Files', extensions: ['*'] },
            ];

        const selected = await open({
          filters: typeFilters,
          multiple: true,
          title: 'Select files to import',
        });

        if (Array.isArray(selected) && selected.length > 0) {
          const invalidExtensions = new Set<string>();
          const allowedExtensions = new Set(allExtensions.map((e) => e.toLowerCase()));

          const resolvedFiles = await Promise.all(
            selected.map(async (path) => {
              if (isAndroid) {
                try {
                  return await invoke<string>('resolve_android_content_uri_name', { uriStr: path });
                } catch (e) {
                  console.error('Failed to resolve URI:', e);
                  return path;
                }
              }
              return path;
            }),
          );

          const validFiles = selected.filter((originalPath, index) => {
            const resolvedName = resolvedFiles[index];
            const ext = resolvedName.split('.').pop()?.toLowerCase() || 'unknown';

            if (!allowedExtensions.has(ext)) {
              invalidExtensions.add(`.${ext}`);
              return false;
            }
            return true;
          });

          if (invalidExtensions.size > 0) {
            const extList = Array.from(invalidExtensions).join(', ');
            if (validFiles.length === 0) {
              toast.error(`Unsupported file format(s) detected: ${extList}`);
              return;
            }
            toast.warning(`Skipped unsupported file format(s): ${extList}`);
          }

          if (isAndroid) {
            const DEFAULT_IMPORT_SETTINGS = {
              filenameTemplate: '{original_filename}',
              organizeByDate: false,
              dateFolderFormat: 'YYYY/MM-DD',
              deleteAfterImport: false,
            };
            await startImportFiles(validFiles, targetPath, DEFAULT_IMPORT_SETTINGS);
            return;
          }

          setUI({ importSourcePaths: validFiles, importTargetFolder: targetPath, isImportModalOpen: true });
        }
      } catch (err) {
        console.error('Failed to open file dialog for import:', err);
      }
    },
    [startImportFiles],
  );

  const handlePasteFiles = useCallback(
    async (mode = 'copy') => {
      const { copiedFilePaths, setProcess } = useProcessStore.getState();
      const { currentFolderPath, setLibrary } = useLibraryStore.getState();

      if (copiedFilePaths.length === 0 || !currentFolderPath) return;

      try {
        if (mode === 'copy') {
          await transferFiles(JobKind.Copy, copiedFilePaths, currentFolderPath);
        } else {
          await transferFiles(JobKind.Move, copiedFilePaths, currentFolderPath);
          setProcess({ copiedFilePaths: [] });
          setLibrary({ multiSelectedPaths: [] });
          await refreshAllFolderTrees();
        }
        await refreshImageList();
      } catch (err) {
        toast.error(`Failed to ${mode} files: ${err}`);
      }
    },
    [refreshImageList, refreshAllFolderTrees],
  );

  return {
    executeDelete,
    handleDeleteSelected,
    handleDeleteRejected,
    handleCreateFolder,
    handleRenameFolder,
    handleSaveRename,
    handleRenameFiles,
    handleStartImport,
    startImportFiles,
    handleImportClick,
    handlePasteFiles,
  };
}
