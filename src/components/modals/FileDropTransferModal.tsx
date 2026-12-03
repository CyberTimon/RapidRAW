import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { useModalGate, type FileDropTransferModalState } from '../../store/useUIStore';
import { FILENAME_VARIABLES } from '../../types/export';
import { Invokes } from '../../types/invokes';
import { TextColors, TextVariants } from '../../types/typography';
import Text from '../ui/Text';

const RECENT_TEMPLATES_KEY = 'fileDropTransfer.recentTemplates';
const MAX_RECENT_TEMPLATES = 8;

export type FileDropTransferMode = 'move' | 'copy';
export type FileTransferConflictAction = 'replace' | 'ignore';

export interface FileDropTransferGroup {
  subdirectory: string;
  paths: string[];
  conflictPaths: string[];
}

interface FileDropTransferModalProps {
  state: FileDropTransferModalState;
  onClose(): void;
  onTransfer(
    mode: FileDropTransferMode,
    destinationFolder: string,
    conflictAction: FileTransferConflictAction,
    groups: FileDropTransferGroup[],
  ): Promise<void>;
}

const getSafeSubdirectory = (value: string): string | null => {
  const normalized = value.replace(/\\/g, '/');
  if (!normalized || normalized.startsWith('/') || /^[a-zA-Z]:/.test(normalized)) return null;

  const segments = normalized.split('/');
  if (segments.some((segment) => !segment || segment === '.' || segment === '..' || segment.includes(':'))) {
    return null;
  }
  return segments.join('/');
};

const readRecentTemplates = (): string[] => {
  const stored = localStorage.getItem(RECENT_TEMPLATES_KEY);
  if (!stored) return [];
  const parsed: unknown = JSON.parse(stored);
  return Array.isArray(parsed) && parsed.every((value) => typeof value === 'string') ? parsed : [];
};

export default function FileDropTransferModal({ state, onClose, onTransfer }: FileDropTransferModalProps) {
  const { t } = useTranslation();
  const { isOpen, sourcePaths, destinationFolder } = state;
  const [mode, setMode] = useState<FileDropTransferMode>('move');
  const [conflictAction, setConflictAction] = useState<FileTransferConflictAction>('ignore');
  const [template, setTemplate] = useState('{YYYY}/{MM}/{DD}');
  const [recentTemplates, setRecentTemplates] = useState<string[]>([]);
  const [groups, setGroups] = useState<FileDropTransferGroup[] | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [transferError, setTransferError] = useState<string | null>(null);
  const [isTransferring, setIsTransferring] = useState(false);
  const templateInputRef = useRef<HTMLInputElement>(null);
  const handleClose = useCallback(() => {
    if (!isTransferring) onClose();
  }, [isTransferring, onClose]);
  useModalGate(isOpen, handleClose);

  useEffect(() => {
    if (!isOpen) return;
    const recent = readRecentTemplates();
    setRecentTemplates(recent);
    setTemplate(recent[0] || '{YYYY}/{MM}/{DD}');
    setMode('move');
    setConflictAction('ignore');
    setTransferError(null);
  }, [isOpen]);

  useEffect(() => {
    if (!isOpen || !template.trim()) {
      setGroups(null);
      setPreviewError(null);
      return;
    }

    let cancelled = false;
    setGroups(null);
    setPreviewError(null);
    const seenPaths = new Set<string>();
    const uniqueSourcePaths = sourcePaths.filter((path) => {
      const sourcePath = path.split('?vc=')[0];
      if (seenPaths.has(sourcePath)) return false;
      seenPaths.add(sourcePath);
      return true;
    });
    Promise.all(
      uniqueSourcePaths.map(async (path, index) => {
        const sequence = String(index + 1).padStart(String(uniqueSourcePaths.length).length, '0');
        const resolved = await invoke<string>(Invokes.ResolveExportFileStem, {
          path: path.split('?vc=')[0],
          filenameTemplate: template.replaceAll('{sequence}', sequence),
        });
        const subdirectory = getSafeSubdirectory(resolved);
        if (!subdirectory) {
          throw new Error(t('modals.fileDropTransfer.invalidSubdirectory'));
        }
        return { path, subdirectory };
      }),
    )
      .then(async (resolvedPaths) => {
        if (cancelled) return;
        const grouped = new Map<string, string[]>();
        resolvedPaths.forEach(({ path, subdirectory }) => {
          const paths = grouped.get(subdirectory) || [];
          paths.push(path);
          grouped.set(subdirectory, paths);
        });
        const groupedPaths = Array.from(grouped, ([subdirectory, paths]) => ({ subdirectory, paths }));
        const resolvedGroups = await Promise.all(
          groupedPaths.map(async (group) => {
            const separator = destinationFolder.includes('\\') ? '\\' : '/';
            const relativePath = group.subdirectory.replace(/\//g, separator);
            const folder = `${destinationFolder.replace(/[\\/]+$/, '')}${separator}${relativePath}`;
            const conflictPaths = await invoke<string[]>(Invokes.GetFileTransferConflicts, {
              sourcePaths: group.paths,
              destinationFolder: folder,
            });
            return { ...group, conflictPaths };
          }),
        );
        if (!cancelled) setGroups(resolvedGroups);
      })
      .catch((error: unknown) => {
        if (!cancelled) setPreviewError(String(error));
      });

    return () => {
      cancelled = true;
    };
  }, [isOpen, sourcePaths, template, t]);

  const handleVariableClick = useCallback((variable: string) => {
    const input = templateInputRef.current;
    if (!input) return;
    const start = input.selectionStart ?? input.value.length;
    const end = input.selectionEnd ?? input.value.length;
    const next = input.value.slice(0, start) + variable + input.value.slice(end);
    setTemplate(next);
    requestAnimationFrame(() => {
      input.focus();
      const cursor = start + variable.length;
      input.setSelectionRange(cursor, cursor);
    });
  }, []);

  const handleSubmit = useCallback(async () => {
    if (!groups || groups.length === 0 || isTransferring) return;
    setIsTransferring(true);
    setTransferError(null);
    try {
      const nextRecent = [template.trim(), ...recentTemplates.filter((item) => item !== template.trim())].slice(
        0,
        MAX_RECENT_TEMPLATES,
      );
      localStorage.setItem(RECENT_TEMPLATES_KEY, JSON.stringify(nextRecent));
      setRecentTemplates(nextRecent);
      await onTransfer(mode, destinationFolder, conflictAction, groups);
      onClose();
    } catch (error) {
      setTransferError(String(error));
    } finally {
      setIsTransferring(false);
    }
  }, [conflictAction, destinationFolder, groups, isTransferring, mode, onClose, onTransfer, recentTemplates, template]);

  if (!isOpen) return null;

  return (
    <div
      aria-modal="true"
      className="fixed inset-0 flex items-center justify-center z-50 bg-black/30 backdrop-blur-xs"
      onClick={handleClose}
      role="dialog"
    >
      <div className="bg-surface rounded-lg shadow-xl p-6 w-full max-w-lg" onClick={(event) => event.stopPropagation()}>
        <Text variant={TextVariants.title} className="mb-5">
          {t('modals.fileDropTransfer.title')}
        </Text>
        <Text variant={TextVariants.small} className="mb-4 text-text-secondary">
          {t('modals.fileDropTransfer.altDropHint')}
        </Text>

        <div className="space-y-5">
          <div>
            <Text variant={TextVariants.heading} className="block mb-2">
              {t('modals.fileDropTransfer.action')}
            </Text>
            <div className="flex gap-2">
              {(['move', 'copy'] as const).map((value) => (
                <button
                  className={`flex-1 px-3 py-2 rounded-md border transition-colors ${
                    mode === value
                      ? 'bg-accent text-button-text border-accent'
                      : 'bg-bg-primary text-text-secondary border-border-color hover:bg-card-active'
                  }`}
                  key={value}
                  onClick={() => setMode(value)}
                  type="button"
                >
                  {t(`modals.fileDropTransfer.${value}`)}
                </button>
              ))}
            </div>
          </div>

          <div>
            <div className="flex items-center justify-between gap-3 mb-2">
              <Text variant={TextVariants.heading}>{t('modals.fileDropTransfer.subdirectory')}</Text>
              <select
                aria-label={t('modals.fileDropTransfer.recentTemplates')}
                className="max-w-56 bg-bg-primary border border-border-color rounded-md px-2 py-1 text-xs text-text-primary"
                disabled={recentTemplates.length === 0}
                onChange={(event) => setTemplate(event.target.value)}
                value={recentTemplates.includes(template) ? template : ''}
              >
                <option value="">{t('modals.fileDropTransfer.recentTemplates')}</option>
                {recentTemplates.map((recent) => (
                  <option key={recent} value={recent}>
                    {recent}
                  </option>
                ))}
              </select>
            </div>
            <input
              className="w-full bg-bg-primary border border-surface rounded-md p-2 text-sm text-text-primary focus:ring-accent focus:border-accent"
              onChange={(event) => setTemplate(event.target.value)}
              ref={templateInputRef}
              type="text"
              value={template}
            />
            <div className="flex flex-wrap gap-2 mt-2">
              {FILENAME_VARIABLES.map((variable) => (
                <button
                  className="px-2 py-1 bg-bg-primary text-text-secondary text-xs rounded-md hover:bg-card-active transition-colors"
                  key={variable}
                  onClick={() => handleVariableClick(variable)}
                  type="button"
                >
                  {variable}
                </button>
              ))}
            </div>
          </div>

          <div className="rounded-md bg-bg-primary p-3">
            <Text variant={TextVariants.heading} className="mb-2">
              {t('modals.fileDropTransfer.preview')}
            </Text>
            {groups ? (
              <>
                {groups.some((group) => group.conflictPaths.length > 0) && (
                  <label className="flex items-center justify-between gap-3 mb-3 text-sm text-text-primary">
                    <span>{t('modals.fileDropTransfer.conflictAction')}</span>
                    <select
                      className="bg-surface border border-border-color rounded-md px-2 py-1 text-sm"
                      onChange={(event) => {
                        if (event.target.value === 'replace' || event.target.value === 'ignore') {
                          setConflictAction(event.target.value);
                        }
                      }}
                      value={conflictAction}
                    >
                      <option value="replace">{t('modals.fileDropTransfer.replace')}</option>
                      <option value="ignore">{t('modals.fileDropTransfer.ignore')}</option>
                    </select>
                  </label>
                )}
                <ul className="space-y-2">
                  {groups.map(({ subdirectory, paths, conflictPaths }) => {
                    const nonConflictingCount = paths.length - conflictPaths.length;
                    return (
                      <li className="text-sm text-text-primary" key={subdirectory}>
                        {nonConflictingCount > 0 &&
                          t('modals.fileDropTransfer.previewGroup', {
                            count: nonConflictingCount,
                            action: t(`modals.fileDropTransfer.${mode}Past`),
                            subdirectory,
                          })}
                        {conflictPaths.length > 0 && (
                          <div className="text-text-secondary">
                            {t('modals.fileDropTransfer.conflictGroup', {
                              count: conflictPaths.length,
                              action: t(`modals.fileDropTransfer.${conflictAction}Past`),
                              subdirectory,
                            })}
                          </div>
                        )}
                      </li>
                    );
                  })}
                </ul>
                {groups.some((group) => group.conflictPaths.length > 0) && (
                  <Text variant={TextVariants.small} className="mt-2">
                    {t('modals.fileDropTransfer.conflictSummary', {
                      count: groups.reduce((total, group) => total + group.conflictPaths.length, 0),
                      action: t(`modals.fileDropTransfer.${conflictAction}Past`),
                    })}
                  </Text>
                )}
              </>
            ) : previewError ? (
              <Text variant={TextVariants.small} color={TextColors.error}>
                {previewError}
              </Text>
            ) : (
              <Text variant={TextVariants.small}>{t('modals.fileDropTransfer.previewLoading')}</Text>
            )}
            {transferError && (
              <Text variant={TextVariants.small} color={TextColors.error} className="block mt-2">
                {transferError}
              </Text>
            )}
          </div>
        </div>

        <div className="flex justify-end gap-3 mt-6">
          <button
            className="px-4 py-2 rounded-md text-text-secondary hover:bg-bg-primary transition-colors"
            disabled={isTransferring}
            onClick={handleClose}
            type="button"
          >
            {t('modals.fileDropTransfer.cancel')}
          </button>
          <button
            className="px-4 py-2 rounded-md bg-accent text-button-text font-semibold hover:bg-accent-hover disabled:opacity-50 disabled:cursor-not-allowed transition-colors"
            disabled={!groups || groups.length === 0 || isTransferring}
            onClick={handleSubmit}
            type="button"
          >
            {isTransferring ? t('modals.fileDropTransfer.transferring') : t('modals.fileDropTransfer.confirm')}
          </button>
        </div>
      </div>
    </div>
  );
}
