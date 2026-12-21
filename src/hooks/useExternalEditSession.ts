import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { exit } from '@tauri-apps/plugin-process';
import i18n from 'i18next';
import { toast } from 'react-toastify';

import { useProcessStore } from '../store/useProcessStore';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { confirmProjectLeave, isProjectPath } from '../store/videoIntegration';
import { Invokes } from '../types/invokes';
import { Album } from '../types/library';
import { filterToAlbumId, getImmichAlbumImages } from '../utils/immichApi';
import { DEFAULT_HDR_HEADROOM, ExportColorSpace, ExportSettings, Status } from '../types/export';
import { debouncedSave } from './useEditorActions';

export function useExternalEditSession(
  handleImageSelect: (path: string) => void,
  handleOpenContainingFolder: (path: string) => Promise<void>,
  handleSelectAlbum: (
    albumId: string,
    albumName: string,
    imagePaths: Array<string>,
    preserveEditor: boolean,
  ) => Promise<boolean | undefined>,
) {
  const filesToOpen = useProcessStore((state) => state.filesToOpen);
  const externalEditSession = useProcessStore((state) => state.externalEditSession);
  const exportStatus = useProcessStore((state) => state.exportState.status);
  const [isFinishing, setIsFinishing] = useState(false);

  const handleImageSelectRef = useRef(handleImageSelect);
  const handleOpenContainingFolderRef = useRef(handleOpenContainingFolder);
  const handleSelectAlbumRef = useRef(handleSelectAlbum);
  useEffect(() => {
    handleImageSelectRef.current = handleImageSelect;
    handleOpenContainingFolderRef.current = handleOpenContainingFolder;
    handleSelectAlbumRef.current = handleSelectAlbum;
  });

  useEffect(() => {
    if (!filesToOpen) return;
    useProcessStore.getState().setProcess({ filesToOpen: null });
    const { paths, skipped, immichAsset } = filesToOpen;
    if (skipped > 0) toast.warning(i18n.t('library.opened.skipped', { count: skipped }));
    const openImmichAsset = async (assetId: string) => {
      const albumId = filterToAlbumId({ assetId });
      const image = (await getImmichAlbumImages(albumId)).find((image) => !image.is_virtual_copy);
      if (!image) {
        toast.warning(i18n.t('library.opened.skipped', { count: 1 }));
        return;
      }
      if (!(await confirmProjectLeave())) return;
      handleImageSelectRef.current(image.path);
      await handleSelectAlbumRef.current(albumId, i18n.t('library.opened.title'), [], true);
    };
    if (immichAsset) {
      openImmichAsset(immichAsset).catch((error) => toast.error(i18n.t('immich.toasts.downloadFailed', { error })));
      return;
    }
    if (paths.length === 0) return;
    const open = async () => {
      if (!isProjectPath(paths[0]) && !(await confirmProjectLeave())) return;
      if (paths.length === 1) {
        handleImageSelectRef.current(paths[0]);
        await handleOpenContainingFolderRef.current(paths[0]);
        return;
      }
      const album = await invoke<Album>(Invokes.SetOpenedAlbum, { name: i18n.t('library.opened.title'), paths });
      handleImageSelectRef.current(album.images[0]);
      useLibraryStore.getState().setLibrary({ albumTree: await invoke(Invokes.GetAlbums) });
      await handleSelectAlbumRef.current(album.id, album.name, album.images, true);
    };
    open().catch((e) => console.error('Failed to open files:', e));
  }, [filesToOpen]);

  useEffect(() => {
    if (!externalEditSession) return;
    setIsFinishing(false);
    handleImageSelectRef.current(externalEditSession.source);
  }, [externalEditSession]);

  useEffect(() => {
    if (!isFinishing) return;
    if (exportStatus === Status.Success) {
      exit(0);
    } else if (exportStatus === Status.Error || exportStatus === Status.Cancelled) {
      setIsFinishing(false);
    }
  }, [isFinishing, exportStatus]);

  const finishExternalEdit = useCallback(async () => {
    const session = useProcessStore.getState().externalEditSession;
    const { selectedImage, adjustments } = useEditorStore.getState();
    if (!session || !selectedImage) return;

    debouncedSave.flush();

    const exportSettings: ExportSettings = {
      filenameTemplate: null,
      jpegQuality: session.jpegQuality,
      tiffBitDepth: 16,
      colorSpace: ExportColorSpace.Srgb,
      hdr: false,
      hdrHeadroom: DEFAULT_HDR_HEADROOM,
      keepMetadata: true,
      preserveTimestamps: false,
      preserveFolders: false,
      destinationType: 'customFolder',
      subfolder: '',
      resize: null,
      border: null,
      pad: null,
      stripGps: false,
      exportMasks: false,
      watermark: null,
    };

    setIsFinishing(true);
    useProcessStore.getState().setExportState({
      destination: session.output,
      status: Status.Exporting,
      progress: { current: 0, total: 1 },
      errorMessage: '',
      exportedCount: undefined,
      skippedCount: undefined,
    });

    try {
      await invoke(Invokes.ExportImages, {
        paths: [session.source],
        outputFolderOrFile: session.output,
        isExplicitFilePath: true,
        baseOriginFolders: [],
        exportSettings,
        outputFormat: session.format,
        currentEditPath: selectedImage.path,
        currentEditAdjustments: adjustments || null,
      });
    } catch (error) {
      setIsFinishing(false);
      useProcessStore.getState().setExportState({
        status: Status.Error,
        errorMessage: typeof error === 'string' ? error : 'Export failed',
      });
    }
  }, []);

  return { externalEditSession, isFinishing, finishExternalEdit };
}
