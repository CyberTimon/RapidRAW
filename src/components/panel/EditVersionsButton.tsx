import { memo, useEffect } from 'react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { Circle, CircleDot, Columns2, CopyPlus, Eye, Image as ImageIcon, ImagePlus, Plus, Trash2 } from 'lucide-react';
import { useContextMenu } from '../../context/ContextMenuContext';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';
import { isPhotoFile, useVideoKind } from '../../store/videoIntegration';
import { OPTION_SEPARATOR, Option } from '../../types/ui';
import { changeEditVersion, compareWith, loadEditVersions, pickCompareImage } from '../../utils/editVersions';

/** Shows which edit version of the open photo is selected; its menu creates, switches, compares and deletes them. */
function EditVersionsButton() {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const path = useEditorStore((s) => s.selectedImage?.path ?? null);
  const isReady = useEditorStore((s) => !!s.selectedImage?.isReady);
  const editVersions = useEditorStore((s) => (s.editVersions?.path === path ? s.editVersions : null));
  const isEditor = useUIStore((s) => s.activeView === 'editor');
  const compareReference = useEditorStore((s) => s.compareReference);
  const inProject = useVideoKind() === 'project';
  const isAvailable = !!path && isEditor && !inProject && isPhotoFile(path);

  // An image restored from the editor's cache skips the metadata load that fetches its versions.
  useEffect(() => {
    if (isAvailable && isReady && path && !editVersions) loadEditVersions(path);
  }, [isAvailable, isReady, path, editVersions]);

  if (!isAvailable) return null;

  const active = editVersions?.active ?? 0;
  const count = editVersions?.versions.length ?? 1;
  const versionName = (index: number) => t('editor.versions.version', { number: index + 1 });

  const confirmDelete = () =>
    useUIStore.getState().setUI({
      confirmModalState: {
        confirmText: t('editor.versions.deleteConfirm'),
        confirmVariant: 'destructive',
        isOpen: true,
        message: t('editor.versions.deleteMessage', { number: active + 1 }),
        onConfirm: () => changeEditVersion({ kind: 'delete', index: active }),
        title: t('editor.versions.deleteTitle'),
      },
    });

  const openMenu = (e: React.MouseEvent<HTMLButtonElement>) => {
    e.preventDefault();
    const rect = e.currentTarget.getBoundingClientRect();
    const others = Array.from({ length: count }, (_, index) => index).filter((index) => index !== active);
    const options: Option[] = [
      ...Array.from({ length: count }, (_, index) => ({
        label: versionName(index),
        icon: index === active ? CircleDot : Circle,
        onClick: () => {
          if (index !== active) changeEditVersion({ kind: 'select', index });
        },
      })),
      { type: OPTION_SEPARATOR },
      { label: t('editor.versions.new'), icon: Plus, onClick: () => changeEditVersion({ kind: 'create' }) },
      {
        label: t('editor.versions.duplicate'),
        icon: CopyPlus,
        onClick: () => changeEditVersion({ kind: 'duplicate' }),
      },
      {
        label: t('editor.versions.compareWith'),
        icon: Columns2,
        disabled: !isReady,
        submenu: [
          { label: t('editor.versions.original'), icon: Eye, onClick: () => compareWith({ kind: 'original' }) },
          ...others.map((index) => ({
            label: versionName(index),
            icon: Circle,
            onClick: () => compareWith({ kind: 'version', index }),
          })),
          ...(compareReference
            ? [
                {
                  label: compareReference.name,
                  icon: ImageIcon,
                  onClick: () => compareWith({ kind: 'reference' }),
                },
              ]
            : []),
          { type: OPTION_SEPARATOR },
          { label: t('editor.versions.compareImage'), icon: ImagePlus, onClick: pickCompareImage },
        ],
      },
      { type: OPTION_SEPARATOR },
      {
        label: t('editor.versions.delete', { number: active + 1 }),
        icon: Trash2,
        isDestructive: true,
        disabled: count < 2,
        onClick: confirmDelete,
      },
    ];
    showContextMenu(rect.left, rect.bottom, options);
  };

  return (
    <button
      className="relative p-2 rounded-md shrink-0 text-text-secondary hover:bg-surface hover:text-text-primary transition-colors"
      onClick={openMenu}
      onContextMenu={openMenu}
      data-tooltip={t('editor.versions.tooltip', { number: active + 1, total: count })}
    >
      <div
        className={clsx(
          'w-5 h-5 rounded-[5px] border-[1.5px] flex items-center justify-center text-[11px] font-bold leading-none',
          count > 1 ? 'border-accent text-text-primary' : 'border-current',
        )}
      >
        {active + 1}
      </div>
      {count > 1 && (
        <span className="absolute bottom-0.5 right-0.5 text-[8px] font-semibold leading-none text-text-secondary">
          {count}
        </span>
      )}
    </button>
  );
}

export default memo(EditVersionsButton);
