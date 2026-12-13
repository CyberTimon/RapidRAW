import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import { Check, CopyPlus, FileEdit, Save, Trash2 } from 'lucide-react';
import { ToolbarMenuItem } from '../editor/ToolbarMenu';
import { SectionAction } from './NavigatorParts';
import CollapsibleSection from '../../ui/CollapsibleSection';
import NameInput from '../../ui/NameInput';
import Text from '../../ui/Text';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { useEditorActions } from '../../../hooks/useEditorActions';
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
import { TextColors } from '../../../types/typography';
import { OPTION_SEPARATOR, type Option } from '../../../types/ui';
import { adjustmentsFromMetadata } from '../../../utils/developDefaults';
import { formatHistoryTime } from '../../../utils/editHistory';

const NO_SNAPSHOTS: { snapshots: Snapshot[]; renamingId: string | null } = { snapshots: [], renamingId: null };

export default function SnapshotsSection({ path }: { path: string }) {
  const { t, i18n } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const { setAdjustments } = useEditorActions();
  const [isOpen, setIsOpen] = useState(true);
  const { snapshots, renamingId } = useSnapshotStore(
    useShallow((state) =>
      state.path === path ? { snapshots: state.snapshots, renamingId: state.renamingId } : NO_SNAPSHOTS,
    ),
  );

  useEffect(() => {
    loadSnapshots(path);
  }, [path]);

  useEffect(() => () => setRenamingSnapshot(null), []);

  const handleApply = (snapshot: Snapshot) =>
    applySnapshot(path, snapshot, (applied) =>
      setAdjustments(
        () => adjustmentsFromMetadata(applied),
        t('editor.snapshots.historyLabel', { name: snapshot.name }),
        { historyKind: 'snapshot', historyLabel: snapshot.name },
      ),
    );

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

  const handleKeyDown = (e: React.KeyboardEvent<HTMLButtonElement>, snapshot: Snapshot) => {
    if (e.key === 'F2') {
      e.preventDefault();
      setRenamingSnapshot(snapshot.id);
    } else if (e.key !== 'Tab') {
      e.currentTarget.blur();
    }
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
    <CollapsibleSection
      title={t('editor.snapshots.title')}
      isOpen={isOpen}
      onToggle={() => setIsOpen((open) => !open)}
      canToggleVisibility={false}
      isContentVisible
      actions={<SectionAction label={t('editor.snapshots.create')} onClick={() => createSnapshot(path)} />}
    >
      {snapshots.length === 0 ? (
        <Text color={TextColors.secondary}>{t('editor.snapshots.empty')}</Text>
      ) : (
        <div className="-mx-3 flex flex-col">
          {snapshots.map((snapshot) => {
            const time = snapshot.at;
            return renamingId === snapshot.id ? (
              <div key={snapshot.id} className="mx-1 my-0.5 px-3 py-2 rounded-md bg-menu-hover flex items-center">
                <NameInput
                  className="w-full min-w-0 -mx-1 px-1 rounded-sm bg-bg-primary text-sm text-text-primary ring-1 ring-accent focus:outline-hidden"
                  initial={snapshot.name}
                  onDone={(name) => handleRename(snapshot, name)}
                />
              </div>
            ) : (
              <ToolbarMenuItem
                key={snapshot.id}
                detail={time ? formatHistoryTime(time, i18n.language) : undefined}
                isSelected={false}
                label={snapshot.name}
                onClick={() => handleApply(snapshot)}
                onContextMenu={(event) => handleContextMenu(event, snapshot)}
                onMouseEnter={() => prefetchSnapshot(path, snapshot)}
                onKeyDown={(event) => handleKeyDown(event, snapshot)}
                tooltip={snapshot.name}
              />
            );
          })}
        </div>
      )}
    </CollapsibleSection>
  );
}
