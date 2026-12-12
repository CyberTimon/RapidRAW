import { memo, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import clsx from 'clsx';
import { Circle, CircleDot, Columns2, CopyPlus, Eye, Image as ImageIcon, ImagePlus, Plus, Trash2 } from 'lucide-react';
import { useContextMenu } from '../../context/ContextMenuContext';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';
import { isPhotoFile, useVideoKind } from '../../store/videoIntegration';
import { OPTION_SEPARATOR, Option } from '../../types/ui';
import {
  changeEditVersion,
  compareWith,
  defaultVersionName,
  loadEditVersions,
  MAX_VERSION_NAME_LENGTH,
  numberedVersionName,
  pickCompareImage,
  renameEditVersion,
  versionName,
} from '../../utils/editVersions';

/** Long enough to tell a double click from a click, short enough not to feel slow. */
const DOUBLE_CLICK_MS = 300;

/** The version's number and a vertical divider, so a renamed version still says which one it is. */
function VersionNumber({ index }: { index: number }) {
  return (
    <>
      <span className="shrink-0 min-w-[1ch] text-right tabular-nums font-semibold">{index + 1}</span>
      <span aria-hidden className="shrink-0 self-stretch w-px bg-text-secondary/40" />
    </>
  );
}

/** Asks before deleting version `index` for good; the modal offers Delete and Cancel. */
const confirmDeleteVersion = (t: TFunction, index: number) =>
  useUIStore.getState().setUI({
    confirmModalState: {
      confirmText: t('editor.versions.deleteConfirm'),
      confirmVariant: 'destructive',
      isOpen: true,
      message: t('editor.versions.deleteMessage', { number: index + 1 }),
      onConfirm: () => changeEditVersion({ kind: 'delete', index }),
      title: t('editor.versions.deleteTitle'),
    },
  });

interface VersionRowProps {
  hideContextMenu(): void;
  index: number;
}

/**
 * One version in the menu: a click selects it and closes the menu, a double click renames it in place,
 * and the trash icon on the right deletes it after a confirmation.
 */
function VersionRow({ hideContextMenu, index }: VersionRowProps) {
  const { t } = useTranslation();
  const editVersions = useEditorStore((s) => (s.editVersions?.path === s.selectedImage?.path ? s.editVersions : null));
  const [isEditing, setIsEditing] = useState(false);
  const clickTimer = useRef<number | undefined>(undefined);
  const isClosed = useRef(false);

  useEffect(() => () => window.clearTimeout(clickTimer.current), []);

  const isActive = (editVersions?.active ?? 0) === index;
  const Icon = isActive ? CircleDot : Circle;
  const name = versionName(editVersions, index);
  const canDelete = (editVersions?.versions.length ?? 1) > 1;

  const finish = (value: string | null) => {
    if (isClosed.current) return;
    isClosed.current = true;
    setIsEditing(false);
    if (value === null) return;
    const trimmed = value.trim();
    const current = editVersions?.names[index] ?? '';
    // Keeping the numbered default as it is must not freeze it into a name.
    const next = !current && trimmed === defaultVersionName(index) ? '' : trimmed;
    if (next !== current) renameEditVersion(index, next);
  };

  if (isEditing) {
    return (
      <div className="px-3 py-1.5 flex items-center gap-3 text-sm text-text-primary">
        <Icon size={16} className="shrink-0" />
        <VersionNumber index={index} />
        <input
          autoFocus
          className="flex-1 min-w-0 bg-bg-primary text-sm rounded-sm px-1.5 py-0.5 outline-hidden border border-accent"
          defaultValue={name}
          maxLength={MAX_VERSION_NAME_LENGTH}
          placeholder={defaultVersionName(index)}
          onBlur={(e) => finish(e.currentTarget.value)}
          onFocus={(e) => e.currentTarget.select()}
          onKeyDown={(e) => {
            // Keeps Escape for the field, so the menu stays open.
            e.stopPropagation();
            if (e.key === 'Enter') finish(e.currentTarget.value);
            else if (e.key === 'Escape') finish(null);
          }}
        />
      </div>
    );
  }

  return (
    <div className="flex items-center rounded-md text-text-primary hover:bg-menu-hover transition-colors duration-150">
      <button
        className="flex-1 min-w-0 text-left px-3 py-2 text-sm flex items-center gap-3"
        data-tooltip={t('editor.versions.renameHint')}
        role="menuitem"
        onClick={() => {
          window.clearTimeout(clickTimer.current);
          clickTimer.current = window.setTimeout(() => {
            hideContextMenu();
            if (!isActive) changeEditVersion({ kind: 'select', index });
          }, DOUBLE_CLICK_MS);
        }}
        onDoubleClick={() => {
          window.clearTimeout(clickTimer.current);
          isClosed.current = false;
          setIsEditing(true);
        }}
      >
        <Icon size={16} className="shrink-0" />
        <VersionNumber index={index} />
        <span className="truncate">{name}</span>
      </button>
      {canDelete && (
        <button
          aria-label={t('editor.versions.delete', { number: index + 1 })}
          className="shrink-0 mr-1 p-1.5 rounded-sm text-text-secondary hover:text-red-400 hover:bg-red-500/20 transition-colors duration-150"
          data-tooltip={t('editor.versions.delete', { number: index + 1 })}
          onClick={() => {
            window.clearTimeout(clickTimer.current);
            hideContextMenu();
            confirmDeleteVersion(t, index);
          }}
          onDoubleClick={(e) => e.stopPropagation()}
        >
          <Trash2 size={14} />
        </button>
      )}
    </div>
  );
}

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

  const openMenu = (e: React.MouseEvent<HTMLButtonElement>) => {
    e.preventDefault();
    const rect = e.currentTarget.getBoundingClientRect();
    const others = Array.from({ length: count }, (_, index) => index).filter((index) => index !== active);
    const options: Option[] = [
      ...Array.from({ length: count }, (_, index) => ({
        icon: index === active ? CircleDot : Circle,
        customComponent: VersionRow,
        customProps: { index },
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
            label: numberedVersionName(editVersions, index),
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
        onClick: () => confirmDeleteVersion(t, active),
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
