import { useEffect } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import { useContextMenu } from '../../context/ContextMenuContext';
import { CLOSED_FILE_DROP_TRANSFER_MENU_STATE, closeMergeModal, useUIStore } from '../../store/useUIStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useProcessStore } from '../../store/useProcessStore';
import CopyPasteSettingsModal from './CopyPasteSettingsModal';
import MergeModal from './MergeModal';
import CreateFolderModal from './CreateFolderModal';
import RenameFolderModal from './RenameFolderModal';
import RenameFileModal from './RenameFileModal';
import ConfirmModal from './ConfirmModal';
import ImportSettingsModal from './ImportSettingsModal';
import CullingModal from './CullingModal';
import CollageModal from './CollageModal';
import FileDropTransferModal, {
  type FileDropTransferGroup,
  type FileDropTransferMode,
  type FileTransferConflictAction,
} from './FileDropTransferModal';
import { ProjectSwitcher, TimelapseModal } from '../../store/videoIntegration';
import { AppSettings } from '../../types/settings';
import { ImageFlag, AlbumItem, AlbumGroup, MergeSettings } from '../../types/library';
import type { Option } from '../../types/ui';
import { CopyPasteSettings } from '../../utils/adjustments';
import {
  DEFAULT_FILE_DROP_TEMPLATE,
  InvalidFileDropTransferPathError,
  readFileDropConflictAction,
  readRecentFileDropTemplates,
  resolveFileDropTransferGroups,
} from '../../utils/fileDropTransfer';

export interface AppModalsProps {
  handleImageSelect: (path: string) => void;
  handleMergeSettingsChange: (settings: MergeSettings) => void;
  handleSaveMerge: () => Promise<string>;
  handleStartMerge: () => void;
  handleCreateFolder: (folderName: string) => Promise<void>;
  handleRenameFolder: (newName: string) => Promise<void>;
  handleSaveRename: (nameTemplate: string) => Promise<void>;
  handleStartImport: (settings: any) => Promise<void>;
  handleSetFlag: (flag: ImageFlag | null, paths?: string[]) => void;
  handleRate: (rating: number, paths?: string[], toggle?: boolean) => void;
  executeDelete: (paths: string[], options: any) => Promise<void>;
  handleSaveCollage: (base64Data: string, firstPath: string) => Promise<string>;
  handleCreateAlbumItem: (name: string, type: 'album' | 'group') => Promise<void>;
  handleRenameAlbumItem: (newName: string) => Promise<void>;
  handleFileDropTransfer: (
    mode: FileDropTransferMode,
    destinationFolder: string,
    conflictAction: FileTransferConflictAction,
    groups: FileDropTransferGroup[],
  ) => Promise<void>;
}

export default function AppModals(props: AppModalsProps) {
  const { t } = useTranslation();
  const { appSettings, handleSettingsChange } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      handleSettingsChange: state.handleSettingsChange,
    })),
  );

  const {
    isCreateFolderModalOpen,
    isRenameFolderModalOpen,
    isRenameFileModalOpen,
    isImportModalOpen,
    isCopyPasteSettingsModalOpen,
    folderActionTarget,
    renameTargetPaths,
    importSourcePaths,
    isCreateAlbumModalOpen,
    isCreateAlbumGroupModalOpen,
    isRenameAlbumModalOpen,
    albumActionTarget,
    confirmModalState,
    mergeModalState,
    cullingModalState,
    collageModalState,
    fileDropTransferMenuState,
    fileDropTransferModalState,
    setUI,
  } = useUIStore(
    useShallow((state) => ({
      isCreateFolderModalOpen: state.isCreateFolderModalOpen,
      isRenameFolderModalOpen: state.isRenameFolderModalOpen,
      isRenameFileModalOpen: state.isRenameFileModalOpen,
      isImportModalOpen: state.isImportModalOpen,
      isCopyPasteSettingsModalOpen: state.isCopyPasteSettingsModalOpen,
      folderActionTarget: state.folderActionTarget,
      renameTargetPaths: state.renameTargetPaths,
      importSourcePaths: state.importSourcePaths,
      isCreateAlbumModalOpen: state.isCreateAlbumModalOpen,
      isCreateAlbumGroupModalOpen: state.isCreateAlbumGroupModalOpen,
      isRenameAlbumModalOpen: state.isRenameAlbumModalOpen,
      albumActionTarget: state.albumActionTarget,
      confirmModalState: state.confirmModalState,
      mergeModalState: state.mergeModalState,
      cullingModalState: state.cullingModalState,
      collageModalState: state.collageModalState,
      fileDropTransferMenuState: state.fileDropTransferMenuState,
      fileDropTransferModalState: state.fileDropTransferModalState,
      setUI: state.setUI,
    })),
  );

  const { showMenuAt } = useContextMenu();

  useEffect(() => {
    if (!fileDropTransferMenuState.isOpen) return;
    const menuState = fileDropTransferMenuState;
    const template = readRecentFileDropTemplates()[0] || DEFAULT_FILE_DROP_TEMPLATE;
    const conflictAction = readFileDropConflictAction();
    const quickTransfer = (mode: FileDropTransferMode) => {
      void resolveFileDropTransferGroups(menuState.sourcePaths, template)
        .then((groups) => props.handleFileDropTransfer(mode, menuState.destinationFolder, conflictAction, groups))
        .catch((error: unknown) => {
          const message =
            error instanceof InvalidFileDropTransferPathError
              ? t('modals.fileDropTransfer.invalidSubdirectory')
              : String(error);
          toast.error(
            t('modals.fileDropTransfer.transferFailed', {
              action: t(`modals.fileDropTransfer.${mode}`),
              error: message,
            }),
          );
        });
    };
    const options: Option[] = [
      {
        label: t('modals.fileDropTransfer.quickMove', { template }),
        onClick: () => quickTransfer('move'),
      },
      {
        label: t('modals.fileDropTransfer.quickCopy', { template }),
        onClick: () => quickTransfer('copy'),
      },
      {
        label: t('modals.fileDropTransfer.configure'),
        onClick: () =>
          setUI({
            fileDropTransferModalState: {
              isOpen: true,
              sourcePaths: menuState.sourcePaths,
              destinationFolder: menuState.destinationFolder,
            },
          }),
      },
    ];
    showMenuAt(new DOMRect(menuState.x, menuState.y, 0, 0), options);
    setUI({ fileDropTransferMenuState: CLOSED_FILE_DROP_TRANSFER_MENU_STATE });
  }, [fileDropTransferMenuState, props.handleFileDropTransfer, setUI, showMenuAt, t]);

  const mergeSourcePaths = mergeModalState.sourcePaths;
  const mergeLoadingPath =
    mergeSourcePaths.length > 0 ? mergeSourcePaths[Math.floor(mergeSourcePaths.length / 2)] : null;
  const mergeThumbnail = useProcessStore((state) =>
    mergeLoadingPath ? state.thumbnails[mergeLoadingPath] : undefined,
  );

  const closeConfirmModal = () => {
    setUI((state) => ({ confirmModalState: { ...state.confirmModalState, isOpen: false } }));
  };

  const currentAlbumData = (() => {
    if (!albumActionTarget) return null;
    const { albumTree } = useLibraryStore.getState();
    const findNode = (nodes: AlbumItem[]): AlbumItem | null => {
      for (const n of nodes) {
        if (n.id === albumActionTarget) return n;
        if (n.type === 'group') {
          const res = findNode((n as AlbumGroup).children);
          if (res) return res;
        }
      }
      return null;
    };
    return findNode(albumTree);
  })();

  const currentAlbumName = currentAlbumData?.name || '';
  const isAlbumGroup = currentAlbumData?.type === 'group';

  return (
    <>
      <CopyPasteSettingsModal
        isOpen={isCopyPasteSettingsModalOpen}
        onClose={() => setUI({ isCopyPasteSettingsModalOpen: false })}
        settings={appSettings?.copyPasteSettings as CopyPasteSettings}
        onSave={(newSettings) =>
          handleSettingsChange({ ...appSettings, copyPasteSettings: newSettings } as AppSettings)
        }
      />
      <MergeModal
        loadingImageUrl={mergeThumbnail || null}
        onClose={closeMergeModal}
        onOpenFile={(path: string) => props.handleImageSelect(path)}
        onSave={props.handleSaveMerge}
        onSettingsChange={props.handleMergeSettingsChange}
        onStart={props.handleStartMerge}
        state={mergeModalState}
      />
      <CreateFolderModal
        isOpen={isCreateFolderModalOpen}
        onClose={() => setUI({ isCreateFolderModalOpen: false })}
        onSave={props.handleCreateFolder}
      />
      <RenameFolderModal
        currentName={folderActionTarget ? folderActionTarget.split(/[\\/]/).pop() || '' : ''}
        isOpen={isRenameFolderModalOpen}
        onClose={() => setUI({ isRenameFolderModalOpen: false })}
        onSave={props.handleRenameFolder}
      />
      <CreateFolderModal
        isOpen={isCreateAlbumModalOpen}
        onClose={() => setUI({ isCreateAlbumModalOpen: false })}
        onSave={(name) => props.handleCreateAlbumItem(name, 'album')}
        title={t('contextMenus.albums.newAlbum')}
        placeholder={t('modals.createAlbum.placeholder')}
        buttonText={t('modals.createFolder.create')}
      />
      <CreateFolderModal
        isOpen={isCreateAlbumGroupModalOpen}
        onClose={() => setUI({ isCreateAlbumGroupModalOpen: false })}
        onSave={(name) => props.handleCreateAlbumItem(name, 'group')}
        title={t('contextMenus.albums.newGroup')}
        placeholder={t('modals.createGroup.placeholder')}
        buttonText={t('modals.createFolder.create')}
      />
      <RenameFolderModal
        currentName={currentAlbumName}
        isOpen={isRenameAlbumModalOpen}
        onClose={() => setUI({ isRenameAlbumModalOpen: false })}
        onSave={props.handleRenameAlbumItem}
        title={isAlbumGroup ? t('contextMenus.albums.renameGroup') : t('contextMenus.albums.renameAlbum')}
        placeholder={isAlbumGroup ? t('modals.renameGroup.placeholder') : t('modals.renameAlbum.placeholder')}
      />
      <RenameFileModal
        filesToRename={renameTargetPaths}
        isOpen={isRenameFileModalOpen}
        onClose={() => setUI({ isRenameFileModalOpen: false })}
        onSave={props.handleSaveRename}
      />
      <ConfirmModal {...confirmModalState} onClose={closeConfirmModal} />
      <ImportSettingsModal
        fileCount={importSourcePaths.length}
        isOpen={isImportModalOpen}
        onClose={() => setUI({ isImportModalOpen: false })}
        onSave={props.handleStartImport}
      />
      <CullingModal
        isOpen={cullingModalState.isOpen}
        onClose={() => setUI({ cullingModalState: { isOpen: false, pathsToCull: [] } })}
        imagePaths={cullingModalState.pathsToCull}
        onApply={(action, paths) => {
          if (action === 'reject') {
            props.handleSetFlag(ImageFlag.Reject, paths);
          } else if (action === 'rate_one') {
            props.handleRate(1, paths, false);
          } else if (action === 'delete') {
            props.executeDelete(paths, { includeAssociated: false });
          }
          setUI({ cullingModalState: { isOpen: false, pathsToCull: [] } });
        }}
      />
      <CollageModal
        isOpen={collageModalState.isOpen}
        onClose={() => setUI({ collageModalState: { isOpen: false, sourceImages: [] } })}
        onSave={props.handleSaveCollage}
        sourceImages={collageModalState.sourceImages}
      />
      <FileDropTransferModal
        state={fileDropTransferModalState}
        onClose={() => setUI({ fileDropTransferModalState: { isOpen: false, sourcePaths: [], destinationFolder: '' } })}
        onTransfer={props.handleFileDropTransfer}
      />
      <TimelapseModal />
      <ProjectSwitcher />
    </>
  );
}
