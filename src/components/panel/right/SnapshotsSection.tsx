import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import { motion } from 'framer-motion';
import { Check, Clock, CopyPlus, FileEdit, Save, Trash2 } from 'lucide-react';
import { SectionAction, SectionBody, SectionHeader } from './NavigatorParts';
import NameInput from '../../ui/NameInput';
import PreviewThumbnail, { isPreviewInterrupted, renderPreviewUrl } from '../../ui/PreviewThumbnail';
import Text from '../../ui/Text';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { useEditorActions, useHoverPreview } from '../../../hooks/useEditorActions';
import { useEditorStore } from '../../../store/useEditorStore';
import {
  applySnapshot,
  createSnapshot,
  deleteSnapshot,
  loadSnapshots,
  prefetchSnapshot,
  renameSnapshot,
  setRenamingSnapshot,
  snapshotToVirtualCopy,
  updateSnapshot,
  useSnapshotStore,
} from '../../../store/useSnapshotStore';
import { useUIStore } from '../../../store/useUIStore';
import type { Snapshot } from '../../../types/editor';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { OPTION_SEPARATOR, type Option } from '../../../types/ui';
import { adjustmentsFromMetadata } from '../../../utils/developDefaults';
import { formatHistoryTime } from '../../../utils/editHistory';

const NO_SNAPSHOTS: { snapshots: Snapshot[]; renamingId: string | null } = { snapshots: [], renamingId: null };

const previewKey = ({ id, at }: Snapshot) => `${id}:${at}`;

const useSnapshotPreviews = (path: string, snapshots: Snapshot[]) => {
  const isReady = useEditorStore((state) => state.selectedImage?.path === path && !!state.selectedImage.isReady);
  const [previews, setPreviews] = useState<Record<string, string | null>>({});
  const made = useRef(new Map<string, string | null>());
  const queue = useRef(Promise.resolve());
  const isMounted = useRef(false);

  useEffect(() => {
    const urls = made.current;
    isMounted.current = true;
    return () => {
      isMounted.current = false;
      urls.forEach((url) => url && URL.revokeObjectURL(url));
      urls.clear();
    };
  }, []);

  useEffect(() => {
    const live = new Set(snapshots.map(previewKey));
    made.current.forEach((url, key) => {
      if (live.has(key)) return;
      if (url) URL.revokeObjectURL(url);
      made.current.delete(key);
    });
    if (!isReady) return;
    let isCurrent = true;
    queue.current = queue.current.then(async () => {
      for (const snapshot of snapshots) {
        const key = previewKey(snapshot);
        if (!isCurrent || !isMounted.current) return;
        if (made.current.has(key)) continue;
        let url: string | null = null;
        try {
          url = await renderPreviewUrl(adjustmentsFromMetadata(await prefetchSnapshot(path, snapshot)));
        } catch (err) {
          if (isPreviewInterrupted(err)) return;
        }
        if (!isMounted.current) {
          if (url) URL.revokeObjectURL(url);
          return;
        }
        made.current.set(key, url);
        setPreviews(Object.fromEntries(made.current));
      }
    });
    return () => {
      isCurrent = false;
    };
  }, [isReady, path, snapshots]);

  return previews;
};

interface SnapshotsSectionProps {
  path: string;
  isOpen: boolean;
  onToggle(): void;
}

export default function SnapshotsSection({ path, isOpen, onToggle }: SnapshotsSectionProps) {
  const { t, i18n } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const { setAdjustments } = useEditorActions();
  const hoverPreview = useHoverPreview();
  const hoveredId = useRef<string | null>(null);
  const { snapshots, renamingId } = useSnapshotStore(
    useShallow((state) =>
      state.path === path ? { snapshots: state.snapshots, renamingId: state.renamingId } : NO_SNAPSHOTS,
    ),
  );
  const previews = useSnapshotPreviews(path, snapshots);

  useEffect(() => {
    loadSnapshots(path);
  }, [path]);

  useEffect(() => () => setRenamingSnapshot(null), []);

  const handleApply = (snapshot: Snapshot) => {
    hoveredId.current = null;
    hoverPreview.show(null);
    applySnapshot(path, snapshot, (applied) =>
      setAdjustments(
        () => adjustmentsFromMetadata(applied),
        t('editor.snapshots.historyLabel', { name: snapshot.name }),
        { historyKind: 'snapshot', historyLabel: snapshot.name },
      ),
    );
  };

  const handleHover = (snapshot: Snapshot) => {
    hoveredId.current = snapshot.id;
    prefetchSnapshot(path, snapshot).then(
      (state) => {
        if (hoveredId.current === snapshot.id) hoverPreview.show(() => adjustmentsFromMetadata(state));
      },
      () => {},
    );
  };

  const handleLeave = () => {
    hoveredId.current = null;
    hoverPreview.leave();
  };

  const confirmDelete = ({ id, name }: Snapshot) =>
    useUIStore.getState().setUI({
      confirmModalState: {
        isOpen: true,
        title: t('editor.snapshots.deleteTitle', { name }),
        message: t('editor.snapshots.deleteMessage', { name }),
        confirmText: t('editor.snapshots.delete'),
        confirmVariant: 'destructive',
        onConfirm: () => deleteSnapshot(path, id),
      },
    });

  const handleRename = ({ id, name }: Snapshot, newName: string | null) => {
    setRenamingSnapshot(null);
    if (newName && newName !== name) renameSnapshot(path, id, newName);
  };

  const handleContextMenu = (event: React.MouseEvent, snapshot: Snapshot) => {
    event.preventDefault();
    event.stopPropagation();
    const options: Option[] = [
      { label: t('editor.snapshots.apply'), icon: Check, onClick: () => handleApply(snapshot) },
      { label: t('editor.snapshots.update'), icon: Save, onClick: () => updateSnapshot(path, snapshot.id) },
      { label: t('editor.snapshots.rename'), icon: FileEdit, onClick: () => setRenamingSnapshot(snapshot.id) },
      {
        label: t('editor.snapshots.virtualCopy'),
        icon: CopyPlus,
        onClick: () => snapshotToVirtualCopy(path, snapshot.id),
      },
      { type: OPTION_SEPARATOR },
      {
        label: t('editor.snapshots.delete'),
        icon: Trash2,
        isDestructive: true,
        onClick: () => confirmDelete(snapshot),
      },
    ];
    showContextMenu(event.clientX, event.clientY, options);
  };

  return (
    <>
      <SectionHeader
        title={t('editor.snapshots.title')}
        isOpen={isOpen}
        onToggle={onToggle}
        action={
          <SectionAction
            label={t('editor.snapshots.create')}
            onClick={() => {
              if (!isOpen) onToggle();
              createSnapshot(path);
            }}
          />
        }
      />
      <SectionBody isOpen={isOpen}>
        {snapshots.length === 0 ? (
          <Text color={TextColors.secondary} className="px-1">
            {t('editor.snapshots.empty')}
          </Text>
        ) : (
          <div className="flex flex-col gap-2">
            {snapshots.map((snapshot) => {
              const isRenaming = renamingId === snapshot.id;
              return (
                <motion.div
                  key={snapshot.id}
                  className="flex items-center gap-3 p-2 rounded-lg bg-surface cursor-pointer"
                  whileTap={{ scale: isRenaming ? 1 : 0.98 }}
                  transition={{ type: 'spring', stiffness: 400, damping: 17 }}
                  onClick={isRenaming ? undefined : () => handleApply(snapshot)}
                  onMouseEnter={isRenaming ? undefined : () => handleHover(snapshot)}
                  onMouseLeave={handleLeave}
                  onContextMenu={(event) => handleContextMenu(event, snapshot)}
                >
                  <PreviewThumbnail url={previews[previewKey(snapshot)]} alt={snapshot.name} />
                  <div className="grow min-w-0 flex flex-col justify-center">
                    {isRenaming ? (
                      <NameInput
                        className="w-full min-w-0 -mx-1 px-1 rounded-sm bg-bg-primary text-sm text-text-primary ring-1 ring-accent focus:outline-hidden"
                        initial={snapshot.name}
                        onDone={(name) => handleRename(snapshot, name)}
                      />
                    ) : (
                      <Text
                        color={TextColors.primary}
                        weight={TextWeights.medium}
                        className="truncate"
                        data-tooltip={snapshot.name}
                      >
                        {snapshot.name}
                      </Text>
                    )}
                    {snapshot.at > 0 && (
                      <div className="flex items-center gap-1.5 mt-0.5">
                        <Clock size={12} className="text-text-secondary" />
                        <Text
                          variant={TextVariants.small}
                          color={TextColors.secondary}
                          className="text-[10px] uppercase tracking-wider"
                        >
                          {formatHistoryTime(snapshot.at, i18n.language)}
                        </Text>
                      </div>
                    )}
                  </div>
                </motion.div>
              );
            })}
          </div>
        )}
      </SectionBody>
    </>
  );
}
