import { createElement, useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { useLibraryStore } from '../store/useLibraryStore';
import { canvasToolState, useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { canOpenInEditor, isProjectPath, photoEditorImage, videoKind } from '../store/videoIntegration';
import { Invokes } from '../types/invokes';
import { ImageFile, ImageFlag, type FolderNode } from '../types/library';
import { LibraryViewMode } from '../types/settings';
import { useSettingsStore } from '../store/useSettingsStore';
import { computeSortedLibrary, runLibrarySearch, serverQuery } from './useSortedLibrary';
import { expandGroupedPaths } from '../utils/imageGrouping';
import { findImageIndex, getImageFlag } from '../utils/imageFlags';
import {
  applyKeywordChange,
  hasKeyword,
  KeywordChange,
  keywordKey,
  keywordLeaf,
  KeywordPath,
  keywordsOf,
  resolveKeyword,
} from '../utils/keywords';
import ActionToast from '../components/ui/ActionToast';
import { albumParentId, findAlbumItem } from '../store/useNavigatorStore';
import { createAlbum, nameList, renameAlbum, reportLibraryError, undoable } from '../utils/libraryOps';
import {
  forgetLibraryChange,
  type LibraryChange,
  nextLibraryRedo,
  nextLibraryUndo,
  recordLibraryChange,
  undoLibraryChange,
} from '../utils/libraryUndo';
import { paintKeyword, useOrganizeStore } from '../store/useOrganizeStore';

const resolveTargetPaths = (paths?: string[]) => {
  const { multiSelectedPaths, imageList } = useLibraryStore.getState();
  const selectedImage = photoEditorImage();

  const selectedPaths = (
    paths || (multiSelectedPaths.length > 0 ? multiSelectedPaths : selectedImage ? [selectedImage.path] : [])
  ).filter((path) => !isProjectPath(path));

  const groupingMode = useSettingsStore.getState().appSettings?.grouping ?? 'off';
  return { selectedPaths, expandedPaths: expandGroupedPaths(imageList, selectedPaths, groupingMode) };
};

const withFlag = (imageList: ImageFile[], paths: string[], flag: ImageFlag | null, onlyFrom?: ImageFlag) => {
  const pathSet = new Set(paths);
  return imageList.map((image) =>
    pathSet.has(image.path) && image.flag !== flag && (!onlyFrom || image.flag === onlyFrom)
      ? { ...image, flag }
      : image,
  );
};

export const openAdjacentImage = (imageList: ImageFile[], currentPath: string, direction: number) => {
  const currentIndex = findImageIndex(imageList, currentPath);
  if (currentIndex === -1) return;
  for (let step = 1; step < imageList.length; step++) {
    const { path } = imageList[(currentIndex + direction * step + imageList.length * step) % imageList.length];
    if (!canOpenInEditor(path)) continue;
    useUIStore.getState().imageSelectHandler?.(path, true);
    return;
  }
};

export const clearLibrarySelection = () => {
  useLibraryStore.getState().setLibrary({
    multiSelectedPaths: [],
    libraryActivePath: null,
    selectionAnchorPath: null,
  });

  if (videoKind() === 'project') return;

  useEditorStore.getState().setEditor({
    selectedImage: null,
    finalPreviewUrl: null,
    uncroppedAdjustedPreviewUrl: null,
    histogram: null,
    waveform: null,
    activeMaskId: null,
    activeMaskContainerId: null,
    activeAiPatchContainerId: null,
    activeAiSubMaskId: null,
    ...canvasToolState(),
    activeRelightLightId: null,
  });
};

interface MetadataSnapshot {
  rating: number;
  flag: ImageFlag | null;
  color: string | null;
}

const FILTER_EXIT_TOAST_ID = 'filter-exit';

const snapshotMetadata = (paths: string[]) => {
  const { imageList, imageRatings } = useLibraryStore.getState();
  const imagesByPath = new Map(imageList.map((image) => [image.path, image]));
  return new Map<string, MetadataSnapshot>(
    paths.flatMap((path) => {
      const image = imagesByPath.get(path);
      return image
        ? [[path, { rating: imageRatings[path] || 0, flag: image.flag ?? null, color: image.label ?? null }]]
        : [];
    }),
  );
};

const restoreMetadata = async (snapshot: Map<string, MetadataSnapshot>) => {
  const current = snapshotMetadata([...snapshot.keys()]);
  const groupChanged = <K extends keyof MetadataSnapshot>(
    field: K,
    force?: (path: string, before: MetadataSnapshot) => boolean,
  ) => {
    const groups = new Map<MetadataSnapshot[K], string[]>();
    snapshot.forEach((before, path) => {
      if (current.get(path)?.[field] === before[field] && !force?.(path, before)) return;
      groups.set(before[field], [...(groups.get(before[field]) ?? []), path]);
    });
    return groups;
  };

  const ratingGroups = groupChanged('rating');
  const restoredRatingPaths = new Set([...ratingGroups.values()].flat());
  // Restoring a rating > 0 clears a reject flag in the backend, so re-send the reject afterwards.
  const flagGroups = groupChanged(
    'flag',
    (path, before) => before.flag === ImageFlag.Reject && before.rating > 0 && restoredRatingPaths.has(path),
  );
  const colorGroups = groupChanged('color');

  useLibraryStore.getState().setLibrary((state) => {
    const imageRatings = { ...state.imageRatings };
    ratingGroups.forEach((paths, rating) => paths.forEach((path) => (imageRatings[path] = rating)));
    const flagPaths = new Set([...flagGroups.values()].flat());
    const colorPaths = new Set([...colorGroups.values()].flat());
    return {
      imageRatings,
      imageList: state.imageList.map((image) => {
        const before = snapshot.get(image.path);
        if (!before || (!flagPaths.has(image.path) && !colorPaths.has(image.path))) return image;
        return { ...image, flag: before.flag, label: colorPaths.has(image.path) ? before.color : image.label };
      }),
    };
  });

  for (const [rating, paths] of ratingGroups) await invoke(Invokes.SetRatingForPaths, { paths, rating });
  for (const [flag, paths] of flagGroups) await invoke(Invokes.SetFlagForPaths, { paths, flag });
  for (const [color, paths] of colorGroups) await invoke(Invokes.SetColorLabelForPaths, { paths, color });
  await runLibrarySearch();
};

const sameMetadata = (a: MetadataSnapshot | undefined, b: MetadataSnapshot) =>
  a?.rating === b.rating && a.flag === b.flag && a.color === b.color;

const recordMetadataChange = (label: string, before: Map<string, MetadataSnapshot>) => {
  const after = snapshotMetadata([...before.keys()]);
  if ([...after].every(([path, value]) => sameMetadata(before.get(path), value))) return null;
  const change: LibraryChange = { label, undo: () => restoreMetadata(before), redo: () => restoreMetadata(after) };
  recordLibraryChange(change);
  return change;
};

const revertLocalMetadata = (snapshot: Map<string, MetadataSnapshot>) =>
  useLibraryStore.getState().setLibrary((state) => {
    const imageRatings = { ...state.imageRatings };
    snapshot.forEach(({ rating }, path) => (imageRatings[path] = rating));
    return {
      imageRatings,
      imageList: state.imageList.map((image) => {
        const before = snapshot.get(image.path);
        return before ? { ...image, flag: before.flag, label: before.color } : image;
      }),
    };
  });

const showFilterExitToast = (
  activePath: string,
  hiddenCount: number,
  change: LibraryChange,
  multiSelectedPaths: string[],
) => {
  const undo = async () => {
    toast.dismiss(FILTER_EXIT_TOAST_ID);
    if (nextLibraryUndo() !== change) return;
    await undoLibraryChange();
    if (nextLibraryRedo() !== change) return;
    if (!useLibraryStore.getState().imageList.some((image) => image.path === activePath)) return;
    useLibraryStore.getState().setLibrary({
      multiSelectedPaths: multiSelectedPaths.includes(activePath) ? multiSelectedPaths : [activePath],
      libraryActivePath: activePath,
      selectionAnchorPath: activePath,
    });
    useUIStore.getState().imageSelectHandler?.(activePath, useUIStore.getState().activeView === 'editor');
  };

  const content = createElement(ActionToast, {
    message:
      hiddenCount === 1
        ? i18n.t('library.filterExit.hiddenSingle', {
            name: activePath.split('?vc=')[0].split(/[\\/]/).pop() || '',
          })
        : i18n.t('library.filterExit.hiddenMultiple', { count: hiddenCount }),
    action: i18n.t('library.filterExit.undo'),
    onAction: () => void undo(),
  });

  if (toast.isActive(FILTER_EXIT_TOAST_ID)) {
    toast.update(FILTER_EXIT_TOAST_ID, { render: content, autoClose: 5000 });
  } else {
    toast(content, { toastId: FILTER_EXIT_TOAST_ID });
  }
};

const trackedActivePath = (changedPaths: string[]) => {
  const { activeView } = useUIStore.getState();
  const activePath =
    activeView === 'editor'
      ? (useEditorStore.getState().selectedImage?.path ?? null)
      : useLibraryStore.getState().libraryActivePath;
  return activePath && changedPaths.includes(activePath) ? activePath : null;
};

const advancePastHiddenActive = (
  activePath: string,
  before: ImageFile[],
  changedPaths: string[],
  change: LibraryChange | null,
  multiSelectedPaths: string[],
) => {
  const after = computeSortedLibrary(useLibraryStore.getState(), useSettingsStore.getState());
  const visible = new Set(after.map((img) => img.path));
  const activeIndex = before.findIndex((img) => img.path === activePath);
  if (activeIndex === -1 || visible.has(activePath)) return false;

  if (change) {
    const changed = new Set(changedPaths);
    const hiddenCount = before.filter((img) => changed.has(img.path) && !visible.has(img.path)).length;
    showFilterExitToast(activePath, hiddenCount, change, multiSelectedPaths);
  }

  const next =
    before.slice(activeIndex + 1).find((img) => visible.has(img.path)) ??
    before
      .slice(0, activeIndex)
      .reverse()
      .find((img) => visible.has(img.path));

  const { activeView } = useUIStore.getState();
  if (next) {
    useLibraryStore
      .getState()
      .setLibrary({ libraryActivePath: next.path, multiSelectedPaths: [next.path], selectionAnchorPath: next.path });
    useUIStore.getState().imageSelectHandler?.(next.path, activeView === 'editor');
  } else if (activeView === 'library') {
    clearLibrarySelection();
  }
  return true;
};

interface MetadataEdit {
  label: string;
  save: () => Promise<unknown>;
  error: string;
}

const applyWithAutoAdvance = async (changedPaths: string[], applyChange: () => void, edit?: MetadataEdit) => {
  const activePath = trackedActivePath(changedPaths);
  const snapshot = edit ? snapshotMetadata(changedPaths) : null;
  const { multiSelectedPaths } = useLibraryStore.getState();
  const before = activePath ? computeSortedLibrary(useLibraryStore.getState(), useSettingsStore.getState()) : [];
  applyChange();
  const change = edit && snapshot ? recordMetadataChange(edit.label, snapshot) : null;
  const advanced =
    !!activePath && advancePastHiddenActive(activePath, before, changedPaths, change, multiSelectedPaths);

  if (edit && snapshot) {
    try {
      await edit.save();
    } catch (err) {
      console.error(err);
      if (change) forgetLibraryChange(change);
      revertLocalMetadata(snapshot);
      toast.error(`${edit.error}: ${err}`);
      return;
    }
  }
  if (!serverQuery(useLibraryStore.getState().searchCriteria)) return;
  await runLibrarySearch();
  if (!activePath || advanced || trackedActivePath(changedPaths) !== activePath) return;
  advancePastHiddenActive(activePath, before, changedPaths, change, multiSelectedPaths);
};

export interface KeywordWrite {
  paths: string[];
  change: KeywordChange;
  fromAi?: boolean;
}

const resolveChange = (change: KeywordChange): KeywordChange => {
  if (!change.add?.length) return change;
  const { flatKeywords } = useOrganizeStore.getState();
  return { ...change, add: change.add.map((path) => resolveKeyword(flatKeywords, path)) };
};

const sendKeywords = ({ paths, change, fromAi }: KeywordWrite) =>
  change.add?.length
    ? invoke(Invokes.AddKeywordsForPaths, { paths, keywords: change.add, fromAi })
    : invoke(Invokes.RemoveKeywordsForPaths, { paths, keywords: change.remove });

const revertKeywordWrites = (written: KeywordWrite[], images: Map<string, ImageFile>): KeywordWrite[] =>
  [...written].reverse().flatMap(({ paths, change }) => {
    const known = paths.filter((path) => images.has(path));
    const had = (path: string, keyword: KeywordPath) => hasKeyword(keywordsOf(images.get(path)), keyword);
    const fromAi = (path: string, keyword: KeywordPath) => hasKeyword(images.get(path)?.from_ai ?? [], keyword);
    return [
      ...(change.add ?? []).map((keyword) => ({
        paths: known.filter((path) => !had(path, keyword)),
        change: { remove: [keyword] },
      })),
      ...(change.remove ?? []).flatMap((keyword) => [
        { paths: known.filter((path) => had(path, keyword) && !fromAi(path, keyword)), change: { add: [keyword] } },
        { paths: known.filter((path) => fromAi(path, keyword)), change: { add: [keyword] }, fromAi: true },
      ]),
    ];
  });

export const writeKeywordBatch = async (writes: KeywordWrite[]) => {
  const images = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  const commands = writes.flatMap(({ paths, change: requested, fromAi }): KeywordWrite[] => {
    const change = resolveChange(requested);
    return paths.length === 0
      ? []
      : [
          ...(change.add?.length ? [{ paths, change: { add: change.add }, fromAi }] : []),
          ...(change.remove?.length ? [{ paths, change: { remove: change.remove } }] : []),
        ];
  });
  const written: KeywordWrite[] = [];
  for (const command of commands) {
    try {
      await sendKeywords(command);
      written.push(command);
    } catch (err) {
      reportLibraryError(err);
      for (const undo of revertKeywordWrites(written, images).filter((write) => write.paths.length > 0)) {
        await sendKeywords(undo).catch((undoErr) => console.error('Failed to revert keywords:', undoErr));
      }
      return false;
    }
  }
  if (written.length === 0) return false;

  const changes = new Map<string, KeywordWrite[]>();
  written.forEach((write) => write.paths.forEach((path) => changes.set(path, [...(changes.get(path) ?? []), write])));
  applyWithAutoAdvance([...changes.keys()], () =>
    useLibraryStore.getState().setLibrary((state) => ({
      imageList: state.imageList.map((image) =>
        (changes.get(image.path) ?? []).reduce((next, { change, fromAi }) => {
          const updated = applyKeywordChange(next, change);
          const existing = new Set(next.keywords.map(keywordKey));
          const added = (change.add ?? []).filter((keyword) => !existing.has(keywordKey(keyword)));
          return fromAi && added.length > 0 ? { ...updated, from_ai: [...updated.from_ai, ...added] } : updated;
        }, image),
      ),
    })),
  );
  return true;
};

export const writeKeywords = (paths: string[], change: KeywordChange) => writeKeywordBatch([{ paths, change }]);

const keywordEdit = (paths: string[], requested: KeywordChange) => {
  const change = resolveChange(requested);
  const images = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  const has = (path: string, keyword: KeywordPath) => hasKeyword(keywordsOf(images.get(path)), keyword);
  const fromAi = (path: string, keyword: KeywordPath) => hasKeyword(images.get(path)?.from_ai ?? [], keyword);
  const apply: KeywordWrite[] = [];
  const revert: KeywordWrite[] = [];
  for (const keyword of change.add ?? []) {
    const targets = paths.filter((path) => !has(path, keyword));
    apply.push({ paths: targets, change: { add: [keyword] } });
    revert.push({ paths: targets.filter((path) => images.has(path)), change: { remove: [keyword] } });
  }
  for (const keyword of change.remove ?? []) {
    const holders = paths.filter((path) => has(path, keyword));
    apply.push({ paths: holders, change: { remove: [keyword] } });
    revert.push(
      { paths: holders.filter((path) => !fromAi(path, keyword)), change: { add: [keyword] } },
      { paths: holders.filter((path) => fromAi(path, keyword)), change: { add: [keyword] }, fromAi: true },
    );
  }
  const changed = apply.filter((write) => write.paths.length > 0);
  return { apply: changed, revert, count: new Set(changed.flatMap((write) => write.paths)).size };
};

export const editKeywords = async (paths: string[], change: KeywordChange, notify = false) => {
  const grouping = useSettingsStore.getState().appSettings?.grouping ?? 'off';
  const targets = expandGroupedPaths(useLibraryStore.getState().imageList, paths, grouping);
  const { apply, revert, count } = keywordEdit(targets, change);
  if (apply.length === 0) return true;
  const isAdd = (change.add?.length ?? 0) > 0;
  const name = nameList((isAdd ? change.add! : (change.remove ?? [])).map(keywordLeaf));
  return undoable(
    isAdd
      ? i18n.t('library.navigator.actions.assignKeyword', { count, name })
      : i18n.t('library.keywording.undo.remove', { count, name }),
    () => writeKeywordBatch(apply),
    () => writeKeywordBatch(revert),
    {
      message: !notify
        ? undefined
        : isAdd
          ? i18n.t('library.keywording.undo.added', { count, name })
          : i18n.t('library.keywording.undo.removed', { count, name }),
    },
  );
};

export function useLibraryActions(handleImageSelect?: (path: string, openInEditor?: boolean) => void) {
  const handleRate = useCallback((newRating: number, paths?: string[], toggle = true) => {
    const { imageRatings, imageList, setLibrary } = useLibraryStore.getState();

    const { selectedPaths, expandedPaths: pathsToRate } = resolveTargetPaths(paths);
    if (selectedPaths.length === 0) return;

    const isRejected = getImageFlag(imageList, selectedPaths[0]) === ImageFlag.Reject;
    const currentRating = imageRatings[selectedPaths[0]] || 0;
    const finalRating = toggle && newRating === currentRating && !isRejected ? 0 : newRating;

    applyWithAutoAdvance(
      pathsToRate,
      () =>
        setLibrary((state) => {
          const newRatings = { ...state.imageRatings };
          pathsToRate.forEach((p) => {
            newRatings[p] = finalRating;
          });
          if (finalRating > 0) {
            return {
              imageRatings: newRatings,
              imageList: withFlag(state.imageList, pathsToRate, null, ImageFlag.Reject),
            };
          }
          return { imageRatings: newRatings };
        }),
      {
        label: i18n.t('library.navigator.actions.rating', { count: selectedPaths.length }),
        save: () => invoke(Invokes.SetRatingForPaths, { paths: pathsToRate, rating: finalRating }),
        error: 'Failed to apply rating',
      },
    );
  }, []);

  const handleSetFlag = useCallback((flag: ImageFlag | null, paths?: string[]) => {
    const { selectedPaths, expandedPaths } = resolveTargetPaths(paths);
    if (expandedPaths.length === 0) return;

    applyWithAutoAdvance(
      expandedPaths,
      () =>
        useLibraryStore.getState().setLibrary((state) => ({
          imageList: withFlag(state.imageList, expandedPaths, flag),
        })),
      {
        label: i18n.t('library.navigator.actions.flag', { count: selectedPaths.length }),
        save: () => invoke(Invokes.SetFlagForPaths, { paths: expandedPaths, flag }),
        error: 'Failed to update flag',
      },
    );
  }, []);

  const handleToggleFlag = useCallback(
    (flag: ImageFlag, paths?: string[]) => {
      const { selectedPaths } = resolveTargetPaths(paths);
      if (selectedPaths.length === 0) return;

      const { imageList } = useLibraryStore.getState();
      const hasFlag = getImageFlag(imageList, selectedPaths[0]) === flag;
      handleSetFlag(hasFlag ? null : flag, selectedPaths);
    },
    [handleSetFlag],
  );

  const handleSetColorLabel = useCallback((color: string | null, paths?: string[]) => {
    const { libraryActivePath, imageList, setLibrary } = useLibraryStore.getState();
    const selectedImage = photoEditorImage();

    const { selectedPaths, expandedPaths: pathsToUpdate } = resolveTargetPaths(paths);
    if (selectedPaths.length === 0) return;

    const primaryPath = selectedImage?.path || libraryActivePath;
    const currentColor = imageList.find((img: ImageFile) => img.path === primaryPath)?.label ?? null;
    const finalColor = color !== null && color === currentColor ? null : color;
    const pathSet = new Set(pathsToUpdate);

    applyWithAutoAdvance(
      pathsToUpdate,
      () =>
        setLibrary((state) => ({
          imageList: state.imageList.map((image: ImageFile) =>
            pathSet.has(image.path) ? { ...image, label: finalColor } : image,
          ),
        })),
      {
        label: i18n.t('library.navigator.actions.colorLabel', { count: selectedPaths.length }),
        save: () => invoke(Invokes.SetColorLabelForPaths, { paths: pathsToUpdate, color: finalColor }),
        error: 'Failed to set color label',
      },
    );
  }, []);

  const handleKeywordsChanged = useCallback(
    (changedPaths: string[], change: KeywordChange) => editKeywords(changedPaths, change),
    [],
  );

  const handleClearSelection = useCallback(() => {
    const activeView = useUIStore.getState().activeView;
    const { selectedImage } = useEditorStore.getState();

    if (activeView === 'editor' && selectedImage) {
      useLibraryStore.getState().setLibrary({
        multiSelectedPaths: [selectedImage.path],
        libraryActivePath: selectedImage.path,
        selectionAnchorPath: selectedImage.path,
      });
    } else {
      clearLibrarySelection();
    }
  }, []);

  const handleMultiSelectClick = useCallback(
    (
      path: string,
      event: any,
      options: {
        onSimpleClick(p: string, isAlreadySelected: boolean): void;
        updateLibraryActivePath: boolean;
        shiftAnchor: string | null;
        visibleImagePaths?: string[];
      },
    ) => {
      const libraryState = useLibraryStore.getState();
      const { multiSelectedPaths, setLibrary } = libraryState;
      const { ctrlKey, metaKey, shiftKey } = event;
      const isCtrlPressed = ctrlKey || metaKey;
      const { shiftAnchor, onSimpleClick, updateLibraryActivePath } = options;

      const isAlreadySelected = multiSelectedPaths.includes(path);

      if (shiftKey && shiftAnchor) {
        const settings = useSettingsStore.getState();
        // Recursive ranges follow the rendered folder order and omit collapsed sections.
        const visibleRangePaths =
          settings.appSettings?.libraryViewMode === LibraryViewMode.Recursive ? options.visibleImagePaths : undefined;
        const rangePaths = visibleRangePaths ?? computeSortedLibrary(libraryState, settings).map((image) => image.path);
        const anchorIndex = rangePaths.indexOf(shiftAnchor);
        const currentIndex = rangePaths.indexOf(path);

        if (currentIndex !== -1 && (anchorIndex !== -1 || visibleRangePaths !== undefined)) {
          // A hidden anchor becomes a one-item range, resetting the anchor to this click.
          const start = anchorIndex === -1 ? currentIndex : Math.min(anchorIndex, currentIndex);
          const end = anchorIndex === -1 ? currentIndex : Math.max(anchorIndex, currentIndex);
          const range = rangePaths.slice(start, end + 1);
          const baseSelection = isCtrlPressed ? multiSelectedPaths : [];
          const newSelection = Array.from(new Set([...baseSelection, ...range]));

          setLibrary({ multiSelectedPaths: newSelection, selectionAnchorPath: path });
          if (updateLibraryActivePath) setLibrary({ libraryActivePath: path });
        }
      } else if (isCtrlPressed) {
        const newSelection = new Set(multiSelectedPaths);
        if (newSelection.has(path)) newSelection.delete(path);
        else newSelection.add(path);

        const newSelectionArray = Array.from(newSelection);
        setLibrary({ multiSelectedPaths: newSelectionArray, selectionAnchorPath: path });

        if (updateLibraryActivePath) {
          if (newSelectionArray.includes(path)) setLibrary({ libraryActivePath: path });
          else if (newSelectionArray.length > 0)
            setLibrary({ libraryActivePath: newSelectionArray[newSelectionArray.length - 1] });
          else setLibrary({ libraryActivePath: null });
        }
      } else {
        onSimpleClick(path, isAlreadySelected);
      }
    },
    [],
  );

  const handleLibraryImageSingleClick = useCallback(
    (path: string, event: any, visibleImagePaths?: string[]) => {
      if (!event.shiftKey && !event.ctrlKey && !event.metaKey && paintKeyword(path)) return;
      const { selectionAnchorPath, libraryActivePath, setLibrary } = useLibraryStore.getState();
      handleMultiSelectClick(path, event, {
        shiftAnchor: selectionAnchorPath ?? libraryActivePath,
        updateLibraryActivePath: true,
        visibleImagePaths,
        onSimpleClick: (p: string, isAlreadySelected: boolean) => {
          if (isAlreadySelected) {
            setLibrary({ libraryActivePath: p, selectionAnchorPath: p });
          } else {
            setLibrary({ multiSelectedPaths: [p], libraryActivePath: p, selectionAnchorPath: p });
          }
          if (handleImageSelect) {
            handleImageSelect(p, false);
          }
        },
      });
    },
    [handleMultiSelectClick, handleImageSelect],
  );

  const handleImageClick = useCallback(
    (path: string, event: any, visibleImagePaths?: string[]) => {
      const { selectionAnchorPath, libraryActivePath, setLibrary } = useLibraryStore.getState();
      const { selectedImage } = useEditorStore.getState();
      const inEditor = !!selectedImage;

      handleMultiSelectClick(path, event, {
        shiftAnchor: selectionAnchorPath ?? (inEditor ? selectedImage.path : libraryActivePath),
        updateLibraryActivePath: !inEditor,
        visibleImagePaths,
        onSimpleClick: (p: string, isAlreadySelected: boolean) => {
          if (!isAlreadySelected) {
            setLibrary({ multiSelectedPaths: [p] });
          }
          if (handleImageSelect) handleImageSelect(p);
          setLibrary({ selectionAnchorPath: p });
        },
      });
    },
    [handleMultiSelectClick, handleImageSelect],
  );

  const refreshAllFolderTrees = useCallback(async () => {
    const { rootPaths, expandedFolders, setLibrary } = useLibraryStore.getState();
    const { appSettings } = useSettingsStore.getState();

    const showImageCounts = appSettings?.enableFolderImageCounts ?? false;
    const pinnedFolders = appSettings?.pinnedFolders || [];
    const expandedArray = Array.from(expandedFolders);

    try {
      const updates: any = {};

      if (rootPaths && rootPaths.length > 0) {
        const treesData = await invoke(Invokes.GetPinnedFolderTrees, {
          paths: rootPaths,
          expandedFolders: expandedArray,
          showImageCounts,
        });
        updates.folderTrees = treesData;
      } else {
        updates.folderTrees = [];
      }

      if (pinnedFolders && pinnedFolders.length > 0) {
        const pinnedTreesData = await invoke(Invokes.GetPinnedFolderTrees, {
          paths: pinnedFolders,
          expandedFolders: expandedArray,
          showImageCounts,
        });
        updates.pinnedFolderTrees = pinnedTreesData;
      } else {
        updates.pinnedFolderTrees = [];
      }

      if (Object.keys(updates).length > 0) {
        setLibrary(updates);
      }
    } catch (err) {
      console.error('Failed to refresh folder trees:', err);
    }
  }, []);

  const handleTogglePinFolder = useCallback(async (path: string) => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    const { expandedFolders, setLibrary } = useLibraryStore.getState();
    if (!appSettings) return;

    const currentPins = appSettings.pinnedFolders || [];
    const isPinned = currentPins.includes(path);
    const newPins = isPinned
      ? currentPins.filter((p: string) => p !== path)
      : [...currentPins, path].sort((a, b) => a.localeCompare(b));

    handleSettingsChange({ ...appSettings, pinnedFolders: newPins });

    try {
      const trees = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
        paths: newPins,
        expandedFolders: Array.from(expandedFolders),
        showImageCounts: appSettings.enableFolderImageCounts ?? false,
      });
      setLibrary({ pinnedFolderTrees: trees });
    } catch (err) {
      toast.error(`Failed to refresh pinned folders: ${err}`);
    }
  }, []);

  const handleCreateAlbumItem = useCallback(async (name: string, type: 'album' | 'group') => {
    const { albumTree } = useLibraryStore.getState();
    const { albumActionTarget } = useUIStore.getState();
    const target = albumActionTarget ? findAlbumItem(albumTree, albumActionTarget) : null;
    const parent = !target ? null : target.type === 'group' ? target.id : (albumParentId(albumTree, target.id) ?? null);
    await createAlbum(parent, name, type);
  }, []);

  const handleRenameAlbumItem = useCallback(async (newName: string) => {
    const { albumActionTarget } = useUIStore.getState();
    if (albumActionTarget) await renameAlbum(albumActionTarget, newName);
  }, []);

  return {
    handleRate,
    handleSetFlag,
    handleToggleFlag,
    handleSetColorLabel,
    handleKeywordsChanged,
    handleClearSelection,
    handleLibraryImageSingleClick,
    handleImageClick,
    refreshAllFolderTrees,
    handleTogglePinFolder,
    handleCreateAlbumItem,
    handleRenameAlbumItem,
  };
}
