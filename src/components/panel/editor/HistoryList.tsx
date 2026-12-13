import { useTranslation } from 'react-i18next';
import { Camera, Trash2 } from 'lucide-react';
import { ToolbarMenuItem } from './ToolbarMenu';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { clearPersistedHistory, prefetchHistoryEntry, useEditorStore } from '../../../store/useEditorStore';
import { createSnapshot } from '../../../store/useSnapshotStore';
import { useUIStore } from '../../../store/useUIStore';
import { useHistoryList, useVideoKind } from '../../../store/videoIntegration';
import { OPTION_SEPARATOR, Panel, type Option } from '../../../types/ui';
import { formatHistoryTime } from '../../../utils/editHistory';

const blurOnKey = (e: React.KeyboardEvent<HTMLButtonElement>) => {
  if (e.key !== 'Tab') e.currentTarget.blur();
};

export default function HistoryList() {
  const { t, i18n } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const history = useHistoryList(true);
  const path = useEditorStore((state) => state.selectedImage?.path);
  const isPhoto = useVideoKind() === 'none';

  const confirmClear = (target: string) =>
    useUIStore.getState().setUI({
      confirmModalState: {
        isOpen: true,
        title: t('editor.history.clear'),
        message: t('editor.history.clearMessage'),
        confirmText: t('editor.history.clear'),
        confirmVariant: 'destructive',
        onConfirm: () => clearPersistedHistory(target),
      },
    });

  const handleContextMenu = (event: React.MouseEvent, index: number) => {
    event.preventDefault();
    event.stopPropagation();
    if (!isPhoto || !path) return;
    const { history: states, historySteps, historyIndex } = useEditorStore.getState();
    const stepId = historySteps[index]?.id;
    const source = index === historyIndex ? {} : stepId ? { stepId } : { adjustments: states[index] ?? undefined };
    const options: Option[] = [
      {
        label: t('editor.history.snapshotFromStep'),
        icon: Camera,
        onClick: () => {
          useUIStore.getState().setPanel(Panel.History);
          createSnapshot(path, source);
        },
      },
      { type: OPTION_SEPARATOR },
      { label: t('editor.history.clear'), icon: Trash2, isDestructive: true, onClick: () => confirmClear(path) },
    ];
    showContextMenu(event.clientX, event.clientY, options);
  };

  const rows = history.labels.map((label, index) => ({ label, index })).reverse();

  return (
    <>
      {rows.map(({ label, index }) => {
        const step = history.steps[index];
        return (
          <ToolbarMenuItem
            key={index}
            detail={step?.time ? formatHistoryTime(step.time, i18n.language) : index > 0 ? index : undefined}
            isDimmed={index > history.index}
            isSelected={index === history.index}
            label={label || t('editor.history.initial')}
            onClick={() => history.goTo(index)}
            onContextMenu={(event) => handleContextMenu(event, index)}
            onMouseEnter={isPhoto ? () => prefetchHistoryEntry(index) : undefined}
            onKeyDown={blurOnKey}
            tooltip={label}
            wrap
          />
        );
      })}
    </>
  );
}
