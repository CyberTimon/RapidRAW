import { useCallback, useEffect, useRef } from 'react';
import { toast } from 'react-toastify';
import { ImageFile, ImageFlag } from '../types/library';
import { Panel } from '../types/ui';
import { MAX_BRUSH_SIZE } from '../utils/maskUtils';
import { ExifOverlay, LibraryViewMode } from '../types/settings';
import { actionFor, comboMapFor, refreshKeyboardLayout, speedEditKeyCode } from '../utils/keyboardUtils';
import { cancelCanvasTool, getZoomContentSize, getZoomPercent, useEditorStore } from '../store/useEditorStore';
import { LibraryGridLayout, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import {
  isPanelVisible,
  toggleBottomPanel,
  toggleSidePanel,
  toggleTimeline,
  usableActivePanel,
  useUIStore,
} from '../store/useUIStore';
import { useProcessStore } from '../store/useProcessStore';
import { applyCrop, cancelCrop, useEditorActions } from './useEditorActions';
import { useLibraryActions } from './useLibraryActions';
import { getDevicePixelRatio } from '../utils/displayScale';
import {
  blocksPhotoAction,
  canOpenInEditor,
  newVideoProject,
  openProjectSwitcher,
  photoEditHistory,
  programCanvas,
  projectMediaRating,
  shortcutEditorState,
  videoEscape,
  videoShortcutMatcher,
} from '../store/videoIntegration';
import { deleteActivePenPoint, hasActivePenPoint } from '../components/panel/editor/overlays/ShapeMaskOverlay';
import { shortcutTargets, toggleSetKeyword } from '../store/useOrganizeStore';
import { isPathsViewId, targetAlbumId } from '../store/useNavigatorStore';
import { addToAlbum } from '../utils/libraryOps';
import { isImmichAlbumId } from '../utils/immichApi';

const SPEED_EDIT_IMAGE_DIRECTIONS: Record<string, number> = { KeyQ: -1, KeyE: 1 };
export const NON_TEXT_INPUT_TYPES = new Set([
  'checkbox',
  'radio',
  'range',
  'button',
  'submit',
  'reset',
  'color',
  'file',
]);

const getParentFolder = (path: string) => {
  const physicalPath = path.split('?vc=')[0];
  const separator = physicalPath.includes('/') ? '/' : '\\';
  const lastSep = physicalPath.lastIndexOf(separator);
  return lastSep === -1 ? physicalPath : physicalPath.slice(0, lastSep);
};

interface KeyboardShortcutsProps {
  sortedImageList: Array<ImageFile>;
  handleBackToLibrary(): void;
  handleDeleteSelected(): void;
  handleDeleteRejected(): void;
  handleGoHome(): void;
  handleImageSelect(path: string, openInEditor?: boolean): void;
  handlePasteFiles(str: string): void;
  handleZoomChange(zoomValue: number, fitToWindow?: boolean): void;
}

const getRowItemCenters = (layout: LibraryGridLayout, row: LibraryGridLayout['rows'][number]) => {
  let x = 0;
  return (row.images ?? []).map((image, i) => {
    const width = row.justifiedWidths ? row.justifiedWidths[i] : layout.itemWidth;
    const center = x + width / 2;
    x += width + layout.gap;
    return { path: image.path, center };
  });
};

export const useKeyboardShortcuts = ({
  sortedImageList,
  handleBackToLibrary,
  handleDeleteSelected,
  handleDeleteRejected,
  handleGoHome,
  handleImageSelect,
  handlePasteFiles,
  handleZoomChange,
}: KeyboardShortcutsProps) => {
  const {
    handleRotate,
    handleAutoStraighten,
    handleCopyAdjustments,
    handlePasteAdjustments,
    handleEnableAdjustments,
    setAdjustments,
    toggleCompare,
  } = useEditorActions();
  const { handleRate, handleSetFlag, handleToggleFlag, handleSetColorLabel, handleClearSelection } =
    useLibraryActions();
  const rate = (rating: number) => {
    const media = projectMediaRating();
    if (media) media.rate(rating);
    else handleRate(rating);
  };
  const toggleFlag = (flag: ImageFlag) => {
    const media = projectMediaRating();
    if (media) media.toggleFlag(flag);
    else handleToggleFlag(flag);
  };
  const setFlag = (flag: ImageFlag | null) => {
    const media = projectMediaRating();
    if (media) media.setFlag(flag);
    else handleSetFlag(flag);
  };

  const sortedListRef = useRef(sortedImageList);
  useEffect(() => {
    sortedListRef.current = sortedImageList;
  }, [sortedImageList]);

  useEffect(() => {
    void refreshKeyboardLayout();
    window.addEventListener('focus', refreshKeyboardLayout);
    return () => window.removeEventListener('focus', refreshKeyboardLayout);
  }, []);

  const handleCopyImagePaths = useCallback(async (paths: Array<string>) => {
    const physicalPaths = [...new Set(paths.map((path) => path.split('?vc=')[0]))];
    if (physicalPaths.length === 0) {
      return;
    }
    try {
      await navigator.clipboard.writeText(physicalPaths.join('\n'));
    } catch (err) {
      console.error('Failed to copy image path to clipboard', err);
      toast.error(`Failed to copy path: ${err}`);
    }
  }, []);

  useEffect(() => {
    const getStoreState = () => {
      const ui = useUIStore.getState();
      return {
        editor: shortcutEditorState(useEditorStore.getState(), ui),
        library: useLibraryStore.getState(),
        ui,
        settings: useSettingsStore.getState(),
        process: useProcessStore.getState(),
      };
    };
    type ShortcutState = ReturnType<typeof getStoreState>;

    const { appSettings, osPlatform } = useSettingsStore.getState();
    const comboMap = comboMapFor('photo', appSettings?.keybinds, osPlatform);
    const matchVideoShortcut = videoShortcutMatcher(appSettings?.keybinds, osPlatform);
    const videoShortcut = (e: KeyboardEvent, s: ShortcutState) =>
      s.ui.activeView === 'editor' ? matchVideoShortcut(e) : null;

    const selectAdjacentImage = (s: ShortcutState, direction: number) => {
      const list = sortedListRef.current;
      const listIndex = list.findIndex((img) => img.path === s.editor.selectedImage!.path);
      const currentIndex = listIndex === -1 && direction < 0 ? 0 : listIndex;
      for (let step = 1; step < list.length; step++) {
        const { path } = list[(currentIndex + direction * step + list.length * step) % list.length];
        if (!canOpenInEditor(path)) continue;
        handleImageSelect(path, true);
        return;
      }
    };

    const getImagePathsForCopy = (s: any): Array<string> => {
      if (s.editor.selectedImage) {
        return [s.editor.selectedImage.path];
      }
      const { libraryActivePath, multiSelectedPaths } = s.library;
      if (multiSelectedPaths.length > 0) {
        const listOrder = new Map(sortedListRef.current.map((image: ImageFile, index: number) => [image.path, index]));
        return [...multiSelectedPaths].sort(
          (a: string, b: string) =>
            (listOrder.get(a) ?? Number.MAX_SAFE_INTEGER) - (listOrder.get(b) ?? Number.MAX_SAFE_INTEGER),
        );
      }
      return libraryActivePath ? [libraryActivePath] : [];
    };

    const actions: Record<string, any> = {
      open_image: {
        shouldFire: (s: any) => s.ui.activeView === 'library' && s.library.libraryActivePath !== null,
        execute: (e: any, s: any) => {
          e.preventDefault();
          handleImageSelect(s.library.libraryActivePath!, true);
        },
      },
      copy_adjustments: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handleCopyAdjustments();
        },
      },
      paste_adjustments: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handlePasteAdjustments();
        },
      },
      copy_image_path: {
        shouldFire: (s: any) => getImagePathsForCopy(s).length > 0,
        execute: (e: any, s: any) => {
          e.preventDefault();
          handleCopyImagePaths(getImagePathsForCopy(s));
        },
      },
      copy_files: {
        shouldFire: (s: any) => s.library.multiSelectedPaths.length > 0,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.process.setProcess({ copiedFilePaths: s.library.multiSelectedPaths });
        },
      },
      paste_files: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handlePasteFiles('copy');
        },
      },
      select_all: {
        shouldFire: () => sortedListRef.current.length > 0,
        execute: (e: any, s: any) => {
          e.preventDefault();
          const selected = new Set(s.library.multiSelectedPaths);
          if (sortedListRef.current.every((f: ImageFile) => selected.has(f.path))) {
            handleClearSelection();
            return;
          }
          s.library.setLibrary({ multiSelectedPaths: sortedListRef.current.map((f: ImageFile) => f.path) });
          if (s.ui.activeView === 'library') {
            const lastPath = sortedListRef.current[sortedListRef.current.length - 1].path;
            s.library.setLibrary({ libraryActivePath: lastPath });
            handleImageSelect(lastPath, false);
          }
        },
      },
      delete_selected: {
        shouldFire: (s: any) =>
          s.ui.activeView !== 'editor' || (!s.editor.activeMaskContainerId && !s.editor.activeAiPatchContainerId),
        execute: (e: any) => {
          e.preventDefault();
          handleDeleteSelected();
        },
      },
      delete_rejected: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleDeleteRejected();
        },
      },
      preview_prev: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          selectAdjacentImage(s, -1);
        },
      },
      preview_next: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          selectAdjacentImage(s, 1);
        },
      },
      zoom_in_step: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          const currentPercent = getZoomPercent(s.editor, programCanvas());
          handleZoomChange(Math.min(currentPercent + 0.1, 2.0));
        },
      },
      zoom_out_step: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          const currentPercent = getZoomPercent(s.editor, programCanvas());
          handleZoomChange(Math.max(currentPercent - 0.1, 0.1));
        },
      },
      cycle_zoom: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          const dpr = getDevicePixelRatio();
          const { baseRenderSize } = s.editor;
          const content = getZoomContentSize(s.editor, programCanvas());
          const currentPercent = Math.round(getZoomPercent(s.editor, programCanvas()) * 100);
          let fitPercent = 100;

          if (content.width > 0 && content.height > 0 && baseRenderSize?.width > 0) {
            const contentAspect = content.width / content.height;
            const baseAspect = baseRenderSize.width / baseRenderSize.height;
            fitPercent =
              contentAspect > baseAspect
                ? Math.round(((baseRenderSize.width * dpr) / content.width) * 100)
                : Math.round(((baseRenderSize.height * dpr) / content.height) * 100);
          }

          const doubleFitPercent = fitPercent * 2;
          if (Math.abs(currentPercent - fitPercent) < 5) {
            handleZoomChange(doubleFitPercent < 100 ? doubleFitPercent / 100 : 1.0);
          } else if (Math.abs(currentPercent - doubleFitPercent) < 5 && doubleFitPercent < 100) {
            handleZoomChange(1.0);
          } else {
            handleZoomChange(0, true);
          }
        },
      },
      zoom_in: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          const currentPercent = getZoomPercent(s.editor, programCanvas());
          handleZoomChange(Math.min(currentPercent * 1.2, 2.0));
        },
      },
      zoom_out: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          const currentPercent = getZoomPercent(s.editor, programCanvas());
          handleZoomChange(Math.max(currentPercent / 1.2, 0.1));
        },
      },
      zoom_fit: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any) => {
          e.preventDefault();
          handleZoomChange(0, true);
        },
      },
      zoom_100: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any) => {
          e.preventDefault();
          handleZoomChange(1.0);
        },
      },
      rotate_left: {
        shouldFire: (s: any) => !!s.editor.selectedImage || !!s.library.libraryActivePath,
        execute: (e: any) => {
          e.preventDefault();
          handleRotate(-90);
        },
      },
      rotate_right: {
        shouldFire: (s: any) => !!s.editor.selectedImage || !!s.library.libraryActivePath,
        execute: (e: any) => {
          e.preventDefault();
          handleRotate(90);
        },
      },
      undo: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage && photoEditHistory().canUndo,
        execute: (e: any) => {
          e.preventDefault();
          photoEditHistory().undo();
        },
      },
      redo: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage && photoEditHistory().canRedo,
        execute: (e: any) => {
          e.preventDefault();
          photoEditHistory().redo();
        },
      },
      toggle_fullscreen: {
        shouldFire: (s: any) => !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.toggleFullScreen();
        },
      },
      toggle_viewer_window: {
        shouldFire: (s: ShortcutState) => s.settings.osPlatform !== 'android',
        execute: (e: KeyboardEvent, s: ShortcutState) => {
          e.preventDefault();
          s.ui.toggleViewerWindow();
        },
      },
      show_original: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any) => {
          e.preventDefault();
          toggleCompare();
        },
      },
      toggle_adjustments: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Adjustments);
        },
      },
      toggle_crop_panel: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Crop);
        },
      },
      toggle_masks: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Masks);
        },
      },
      toggle_ai: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Ai);
        },
      },
      toggle_presets: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Presets);
        },
      },
      toggle_history: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: ShortcutState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.History);
        },
      },
      toggle_metadata: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Metadata);
        },
      },
      toggle_folder_tree: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setPanel(Panel.FolderTree);
        },
      },
      toggle_analytics: {
        shouldFire: (s: any) => !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          const nextVisibility = !s.editor.isWaveformVisible;
          s.editor.setEditor({ isWaveformVisible: nextVisibility });
          s.settings.handleSettingsChange({
            ...s.settings.appSettings,
            isWaveformVisible: nextVisibility,
          });
        },
      },
      toggle_export: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Export);
        },
      },
      toggle_left_panel: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          toggleSidePanel('left');
        },
      },
      toggle_right_panel: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          toggleSidePanel('right');
        },
      },
      toggle_bottom_panel: {
        shouldFire: (s: any) => s.ui.activeView !== 'library',
        execute: (e: any, s: any) => {
          e.preventDefault();
          if (s.ui.workspaceMode === 'video') toggleTimeline();
          else toggleBottomPanel();
        },
      },
      toggle_library_exif: {
        shouldFire: (s: any) =>
          s.ui.activeView === 'library' || (s.ui.filmstripShowFileInfo && isPanelVisible(s.ui, Panel.Filmstrip)),
        execute: (e: any, s: any) => {
          e.preventDefault();
          const current = s.settings.appSettings?.exifOverlay || ExifOverlay.Off;
          const nextState = {
            [ExifOverlay.Off]: ExifOverlay.Hover,
            [ExifOverlay.Hover]: ExifOverlay.Always,
            [ExifOverlay.Always]: ExifOverlay.Off,
          }[current as ExifOverlay];
          s.settings.handleSettingsChange({ ...s.settings.appSettings, exifOverlay: nextState });
        },
      },
      open_settings: {
        shouldFire: () => true,
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.setUI({ isSettingsOpen: true });
        },
      },
      focus_search: {
        shouldFire: (s: any) => s.ui.activeView === 'library',
        execute: (e: any, s: any) => {
          e.preventDefault();
          s.ui.requestSearchFocus();
        },
      },
      new_video_project: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          newVideoProject();
        },
      },
      open_recent_project: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          openProjectSwitcher();
        },
      },
      toggle_crop: {
        shouldFire: (s: any) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: any, s: any) => {
          e.preventDefault();
          if (s.ui.activePanel === Panel.Crop) {
            s.editor.setEditor({ isStraightenActive: !s.editor.isStraightenActive });
          } else {
            s.ui.setPanel(Panel.Crop);
            s.editor.setEditor({ isStraightenActive: true });
          }
        },
      },
      auto_straighten: {
        shouldFire: (s: ShortcutState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: ShortcutState) => {
          e.preventDefault();
          if (s.ui.activePanel !== Panel.Crop) {
            s.ui.setPanel(Panel.Crop);
          }
          handleAutoStraighten();
        },
      },
      toggle_black_white: {
        shouldFire: (s: ShortcutState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: ShortcutState) => {
          e.preventDefault();
          handleEnableAdjustments([s.editor.selectedImage!.path], {
            monochromeEnabled: !s.editor.adjustments.monochromeEnabled,
          });
        },
      },
      rate_0: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          rate(0);
        },
      },
      rate_1: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          rate(1);
        },
      },
      rate_2: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          rate(2);
        },
      },
      rate_3: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          rate(3);
        },
      },
      rate_4: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          rate(4);
        },
      },
      rate_5: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          rate(5);
        },
      },
      toggle_pick: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleFlag(ImageFlag.Pick);
        },
      },
      toggle_reject: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleFlag(ImageFlag.Reject);
        },
      },
      unflag: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          setFlag(null);
        },
      },
      color_label_none: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handleSetColorLabel(null);
        },
      },
      color_label_red: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handleSetColorLabel('red');
        },
      },
      color_label_yellow: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handleSetColorLabel('yellow');
        },
      },
      color_label_green: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handleSetColorLabel('green');
        },
      },
      color_label_blue: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handleSetColorLabel('blue');
        },
      },
      color_label_purple: {
        shouldFire: () => true,
        execute: (e: any) => {
          e.preventDefault();
          handleSetColorLabel('purple');
        },
      },
      ...Object.fromEntries(
        Array.from({ length: 9 }, (_, index) => [
          `keyword_set_${index + 1}`,
          {
            shouldFire: (s: ShortcutState) => s.ui.activeView === 'library' || !!s.editor.selectedImage,
            execute: (e: KeyboardEvent) => {
              e.preventDefault();
              toggleSetKeyword(index);
            },
          },
        ]),
      ),
      add_to_target_album: {
        shouldFire: (s: ShortcutState) =>
          (s.ui.activeView === 'library' || !!s.editor.selectedImage) && !isImmichAlbumId(s.library.activeAlbumId),
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          if (e.repeat) return;
          void addToAlbum(targetAlbumId(), shortcutTargets(), true);
        },
      },
      toggle_mask_overlay: {
        shouldFire: (s: ShortcutState) =>
          s.ui.activeView === 'editor' && !!s.editor.selectedImage && usableActivePanel(s.ui) === Panel.Masks,
        execute: (e: KeyboardEvent, s: ShortcutState) => {
          e.preventDefault();
          s.editor.setEditor({ isMaskOverlayHidden: !s.editor.isMaskOverlayHidden });
        },
      },
      brush_size_up: {
        shouldFire: (s: any) =>
          s.ui.activeView === 'editor' &&
          !!s.editor.selectedImage &&
          (usableActivePanel(s.ui) === Panel.Masks || usableActivePanel(s.ui) === Panel.Ai),
        execute: (e: any, s: any) => {
          e.preventDefault();
          const currentSettings = s.editor.brushSettings || { size: 100 };
          const newSize = Math.min((currentSettings.size || 100) + 10, MAX_BRUSH_SIZE);
          s.editor.setEditor({
            brushSettings: { ...currentSettings, size: newSize },
          });
        },
      },
      brush_size_down: {
        shouldFire: (s: any) =>
          s.ui.activeView === 'editor' &&
          !!s.editor.selectedImage &&
          (usableActivePanel(s.ui) === Panel.Masks || usableActivePanel(s.ui) === Panel.Ai),
        execute: (e: any, s: any) => {
          e.preventDefault();
          const currentSettings = s.editor.brushSettings || { size: 100 };
          const newSize = Math.max((currentSettings.size || 100) - 10, 1);
          s.editor.setEditor({
            brushSettings: { ...currentSettings, size: newSize },
          });
        },
      },
    };

    const builtinShortcuts = [
      {
        match: (e: KeyboardEvent, s: ShortcutState) =>
          s.editor.isSpeedEditActive &&
          !!s.editor.selectedImage &&
          speedEditKeyCode(e, s.settings.osPlatform) in SPEED_EDIT_IMAGE_DIRECTIONS,
        execute: (e: KeyboardEvent, s: ShortcutState) => {
          e.preventDefault();
          selectAdjacentImage(s, SPEED_EDIT_IMAGE_DIRECTIONS[speedEditKeyCode(e, s.settings.osPlatform)]);
        },
      },
      {
        match: (e: KeyboardEvent) => e.code === 'Escape',
        execute: (e: KeyboardEvent, s: any) => {
          e.preventDefault();
          if (cancelCanvasTool()) return;
          if (s.ui.customEscapeHandler) s.ui.customEscapeHandler();
          else if (s.editor.activeAiSubMaskId) s.editor.setEditor({ activeAiSubMaskId: null });
          else if (s.editor.activeAiPatchContainerId) s.editor.setEditor({ activeAiPatchContainerId: null });
          else if (s.editor.activeMaskId) s.editor.setEditor({ activeMaskId: null });
          else if (s.editor.activeMaskContainerId) s.editor.setEditor({ activeMaskContainerId: null });
          else if (s.ui.activeView === 'editor' && s.ui.activePanel === Panel.Crop) cancelCrop();
          else if (s.ui.isFullScreen) s.ui.toggleFullScreen();
          else if (videoEscape()) return;
          else if (s.ui.activeView === 'editor') handleBackToLibrary();
          else if (s.ui.activeView === 'library' && s.library.rootPaths?.length > 0) handleGoHome();
        },
      },
      {
        match: (e: KeyboardEvent, s: ShortcutState) =>
          s.ui.activeView === 'editor' && (e.code === 'Delete' || e.code === 'Backspace') && hasActivePenPoint(),
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          deleteActivePenPoint();
        },
      },
      {
        match: (e: KeyboardEvent, s: any) => {
          const isDeleteKey = s.settings.osPlatform === 'macos' ? e.code === 'Backspace' : e.code === 'Delete';
          return (
            s.ui.activeView === 'editor' &&
            isDeleteKey &&
            (!!s.editor.activeMaskContainerId || !!s.editor.activeAiPatchContainerId)
          );
        },
        execute: (e: KeyboardEvent, s: any) => {
          e.preventDefault();
          if (s.editor.activeMaskContainerId) {
            setAdjustments((prev: any) => ({
              ...prev,
              masks: prev.masks.filter((c: any) => c.id !== s.editor.activeMaskContainerId),
            }));
            s.editor.setEditor({ activeMaskContainerId: null, activeMaskId: null });
          } else if (s.editor.activeAiPatchContainerId) {
            setAdjustments((prev: any) => ({
              ...prev,
              aiPatches: prev.aiPatches.filter((c: any) => c.id !== s.editor.activeAiPatchContainerId),
            }));
            s.editor.setEditor({ activeAiPatchContainerId: null, activeAiSubMaskId: null });
          }
        },
      },
      {
        match: (e: KeyboardEvent, s: ShortcutState) => videoShortcut(e, s) !== null,
        execute: (e: KeyboardEvent, s: ShortcutState) => {
          e.preventDefault();
          videoShortcut(e, s)?.();
        },
      },
      {
        match: (e: KeyboardEvent, s: any) =>
          (e.code === 'Enter' || e.code === 'NumpadEnter') &&
          !e.ctrlKey &&
          !e.metaKey &&
          !e.altKey &&
          s.ui.activeView === 'editor' &&
          s.ui.activePanel === Panel.Crop,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          applyCrop();
        },
      },
      {
        match: (e: KeyboardEvent, s: ShortcutState) =>
          s.ui.activeView === 'library' &&
          ['Home', 'End', 'PageUp', 'PageDown'].includes(e.code) &&
          !e.defaultPrevented &&
          !e.isComposing &&
          !e.ctrlKey &&
          !e.metaKey &&
          !e.altKey &&
          !e.shiftKey &&
          !s.ui.isCreateAlbumModalOpen &&
          !s.ui.isCreateAlbumGroupModalOpen &&
          !s.ui.isRenameAlbumModalOpen &&
          !(
            e.target instanceof Element &&
            e.target.closest(
              'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="combobox"]',
            )
          ) &&
          !document.querySelector('[role="dialog"], [role="listbox"], [role="menu"], [data-dropdown-menu]'),
        execute: (e: KeyboardEvent, s: ShortcutState) => {
          const layout = s.library.libraryGridLayout;
          if (!layout) return;
          const rows = layout.rows.flatMap((row, index) =>
            row.type === 'images' && row.images?.length
              ? [{ ...row, images: row.images, top: layout.rowTops[index] }]
              : [],
          );
          if (rows.length === 0) return;
          e.preventDefault();
          const backwards = e.code === 'Home' || e.code === 'PageUp';
          let path =
            e.code === 'End' || e.code === 'PageUp' ? rows.at(-1)!.images.at(-1)!.path : rows[0].images[0].path;
          if (e.code === 'PageUp' || e.code === 'PageDown') {
            const rowIndex = rows.findIndex((row) =>
              row.images.some((image) => image.path === s.library.libraryActivePath),
            );
            if (rowIndex !== -1) {
              const row = rows[rowIndex];
              const direction = backwards ? -1 : 1;
              const targetTop = row.top + direction * layout.viewportHeight;
              let targetIndex = Math.max(0, Math.min(rows.length - 1, rowIndex + direction));
              for (let i = targetIndex + direction; i >= 0 && i < rows.length; i += direction) {
                if (Math.abs(rows[i].top - targetTop) >= Math.abs(rows[targetIndex].top - targetTop)) break;
                targetIndex = i;
              }
              const center = getRowItemCenters(layout, row).find(
                (item) => item.path === s.library.libraryActivePath,
              )!.center;
              path = getRowItemCenters(layout, rows[targetIndex]).reduce((best, item) =>
                Math.abs(item.center - center) < Math.abs(best.center - center) ? item : best,
              ).path;
            }
          }
          s.library.setLibrary({ libraryActivePath: path, multiSelectedPaths: [path], selectionAnchorPath: path });
          handleImageSelect(path, false);
        },
      },
      {
        match: (e: KeyboardEvent, s: any) =>
          s.ui.activeView === 'library' && ['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(e.code),
        execute: (e: KeyboardEvent, s: any) => {
          e.preventDefault();
          const activePath = s.library.libraryActivePath;
          if (!activePath || sortedListRef.current.length === 0) return;
          const selectPath = (path: string) => {
            s.library.setLibrary({ libraryActivePath: path, multiSelectedPaths: [path] });
            handleImageSelect(path, false);
          };
          const isVertical = e.code === 'ArrowUp' || e.code === 'ArrowDown';
          const isNext = e.code === 'ArrowRight' || e.code === 'ArrowDown';
          const layout: LibraryGridLayout | null = s.library.libraryGridLayout;
          const gridRows = layout ? layout.rows.filter((row) => row.type === 'images') : [];
          const rowIndex = isVertical
            ? gridRows.findIndex((row) => row.images?.some((image) => image.path === activePath))
            : -1;
          if (rowIndex !== -1) {
            const targetRow = gridRows[rowIndex + (isNext ? 1 : -1)];
            if (!targetRow) return;
            const center = getRowItemCenters(layout!, gridRows[rowIndex]).find(
              (item) => item.path === activePath,
            )!.center;
            const closest = getRowItemCenters(layout!, targetRow).reduce((best, item) =>
              Math.abs(item.center - center) < Math.abs(best.center - center) ? item : best,
            );
            selectPath(closest.path);
            return;
          }
          const recursive =
            s.settings.appSettings?.libraryViewMode === LibraryViewMode.Recursive &&
            !isPathsViewId(s.library.activeAlbumId);
          const navigationList = recursive
            ? sortedListRef.current.filter((img) => getParentFolder(img.path) === getParentFolder(activePath))
            : sortedListRef.current;
          const currentIndex = navigationList.findIndex((img) => img.path === activePath);
          if (currentIndex === -1) return;
          let nextIndex = isNext ? currentIndex + 1 : currentIndex - 1;
          if (nextIndex >= navigationList.length) nextIndex = 0;
          if (nextIndex < 0) nextIndex = navigationList.length - 1;
          const nextImage = navigationList[nextIndex];
          if (nextImage) selectPath(nextImage.path);
        },
      },
    ];

    const handleKeyDown = (event: KeyboardEvent) => {
      const state = getStoreState();

      if (state.ui.openModals > 0) return;

      if (state.ui.isSettingsOpen) {
        if (event.code === 'Escape') {
          event.preventDefault();
          state.ui.setUI({ isSettingsOpen: false });
        }
        return;
      }

      const target = event.target;
      const isInputTarget =
        target instanceof HTMLTextAreaElement ||
        (target instanceof HTMLInputElement && !NON_TEXT_INPUT_TYPES.has(target.type));
      if (isInputTarget) return;

      for (const builtin of builtinShortcuts) {
        if (builtin.match(event, state)) {
          builtin.execute(event, state);
          return;
        }
      }

      const action = actionFor(event, comboMap, state.settings.osPlatform);

      if (action && blocksPhotoAction(action)) {
        event.preventDefault();
        return;
      }

      if (action) {
        const handler = actions[action];
        if (handler && (!handler.shouldFire || handler.shouldFire(state))) {
          handler.execute(event, state);
          return;
        }
      }
    };

    window.addEventListener('keydown', handleKeyDown);
    return () => {
      window.removeEventListener('keydown', handleKeyDown);
    };
  }, [
    handleBackToLibrary,
    handleDeleteSelected,
    handleDeleteRejected,
    handleGoHome,
    handleImageSelect,
    handlePasteFiles,
    handleZoomChange,
    handleRotate,
    handleAutoStraighten,
    handleCopyAdjustments,
    handleCopyImagePaths,
    handlePasteAdjustments,
    handleEnableAdjustments,
    handleRate,
    handleSetFlag,
    handleToggleFlag,
    handleSetColorLabel,
    setAdjustments,
    handleClearSelection,
    toggleCompare,
  ]);
};
