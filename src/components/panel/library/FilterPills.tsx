import { Fragment, ReactNode, useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { AnimatePresence, motion } from 'framer-motion';
import clsx from 'clsx';
import { BookmarkPlus, Plus, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { ParseKeys, TFunction } from 'i18next';
import { useShallow } from 'zustand/react/shallow';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { openSmartAlbumEditor } from '../../../store/useOrganizeStore';
import { currentViewRule } from '../../../hooks/useSortedLibrary';
import { keywordLabel, parseKeyword } from '../../../utils/keywords';
import { compilePills } from '../../../utils/libraryFilter';
import { RuleCondition, conditionQuery, newCondition, opValueKind, ruleField } from '../../../utils/smartRules';
import { ALL_COLORS } from '../QuickFilter';
import { ConditionRow, choiceLabel } from '../../modals/SmartAlbumModal';
import Button from '../../ui/Button';

const POPOVER_WIDTH = 680;
const MENU_SELECTOR = '[data-dropdown-menu], [role="menu"], [role="listbox"]';
const LABEL_COLORS = new Map(ALL_COLORS.map((color) => [color.name, color.color]));

const conditionValue = (t: TFunction, condition: RuleCondition) => {
  const { field, op, value, value2 } = condition;
  const kind = opValueKind(field, op);
  if (kind === 'none') return '';
  if (kind === 'choice') return ruleField(field).choices?.includes(value) ? choiceLabel(t, value) : value;
  if (kind === 'keyword') return keywordLabel(parseKeyword(value.replace(/[|/]/g, '>')));
  if (kind === 'relative') {
    const match = value.match(/^(\d+)([dwmy])$/);
    return match ? `${match[1]} ${t(`library.smartAlbum.units.${match[2]}` as ParseKeys)}` : value;
  }
  return op === 'between' ? `${value} ${t('library.smartAlbum.and')} ${value2}` : value;
};

const conditionLead = (t: TFunction, { field, op }: RuleCondition) => {
  if (field === 'text' && op === 'contains') return '';
  return `${t(`library.smartAlbum.fields.${field}` as ParseKeys)} ${t(`library.smartAlbum.ops.${op}` as ParseKeys)}`;
};

function ConditionText({ t, condition }: { t: TFunction; condition: RuleCondition }) {
  const lead = conditionLead(t, condition);
  const value = conditionValue(t, condition);
  const dot = condition.field === 'label' ? LABEL_COLORS.get(condition.value.toLowerCase()) : undefined;
  return (
    <>
      {lead && <span className="text-text-secondary shrink-0">{lead}</span>}
      {dot && <span className="w-2.5 h-2.5 rounded-full shrink-0" style={{ backgroundColor: dot }} />}
      {value && <span className="text-text-primary font-medium truncate min-w-0">{value}</span>}
    </>
  );
}

const conditionSentence = (t: TFunction, condition: RuleCondition) =>
  [conditionLead(t, condition), conditionValue(t, condition)].filter(Boolean).join(' ');

function Pill({
  children,
  tooltip,
  onClick,
  onRemove,
}: {
  children: ReactNode;
  tooltip?: string;
  onClick?(anchor: DOMRect): void;
  onRemove(): void;
}) {
  return (
    <div
      className={clsx(
        'h-7 pl-2.5 pr-1 rounded-full bg-surface flex items-center gap-1.5 text-xs min-w-0 max-w-[24rem]',
        onClick && 'cursor-pointer hover:bg-card-active',
      )}
      onClick={(e) => onClick?.(e.currentTarget.getBoundingClientRect())}
      data-tooltip={tooltip}
    >
      <span className="flex items-center gap-1 min-w-0 overflow-hidden">{children}</span>
      <button
        onClick={(e) => {
          e.stopPropagation();
          onRemove();
        }}
        className="p-0.5 rounded-full text-text-secondary hover:text-text-primary hover:bg-black/20 shrink-0"
      >
        <X size={12} />
      </button>
    </div>
  );
}

interface Editing {
  index: number | null;
  condition: RuleCondition;
  anchor: DOMRect;
}

export function ConditionPopover({
  editing,
  align = 'start',
  onChange,
  onAdd,
  onRemove,
  onClose,
}: {
  editing: Editing;
  align?: 'start' | 'end';
  onChange(next: RuleCondition): void;
  onAdd(): void;
  onRemove(): void;
  onClose(): void;
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLDivElement>(null);
  const isNew = editing.index === null;

  useEffect(() => {
    if (isNew) (ref.current?.querySelector('input') ?? ref.current)?.focus();
  }, [isNew]);

  useEffect(() => {
    const onPointer = (event: MouseEvent) => {
      const target = event.target as Element;
      if (!ref.current?.contains(target) && !target.closest?.(MENU_SELECTOR)) onClose();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    document.addEventListener('mousedown', onPointer);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onPointer);
      document.removeEventListener('keydown', onKey);
    };
  }, [onClose]);

  const width = Math.min(POPOVER_WIDTH, window.innerWidth - 16);
  const start = align === 'end' ? editing.anchor.right - width : editing.anchor.left;
  const left = Math.max(8, Math.min(start, window.innerWidth - width - 8));

  const handleInputKeys = (event: React.KeyboardEvent) => {
    if (!(event.target instanceof HTMLInputElement) || !ref.current?.contains(event.target)) return;
    if (event.key === 'Escape') {
      onClose();
    } else if (event.key === 'Enter' && conditionQuery(editing.condition)) {
      event.preventDefault();
      if (isNew) onAdd();
      else onClose();
    }
  };

  return createPortal(
    <div
      ref={ref}
      tabIndex={-1}
      onKeyDownCapture={handleInputKeys}
      className="fixed z-50 bg-surface/95 backdrop-blur-md rounded-lg shadow-xl p-3 space-y-3 outline-hidden"
      style={{ left, top: editing.anchor.bottom + 6, width }}
    >
      <ConditionRow condition={editing.condition} onChange={onChange} onRemove={onRemove} />
      {isNew && (
        <div className="flex justify-end">
          <Button onClick={onAdd} disabled={!conditionQuery(editing.condition)}>
            {t('library.smartAlbum.addRule')}
          </Button>
        </div>
      )}
    </div>,
    document.body,
  );
}

export default function FilterPills() {
  const { t } = useTranslation();
  const { tags, setSearchCriteria } = useLibraryStore(
    useShallow((state) => ({ tags: state.searchCriteria.tags, setSearchCriteria: state.setSearchCriteria })),
  );
  const [editing, setEditing] = useState<Editing | null>(null);
  const { infos, groups } = compilePills(tags);
  const isVisible = tags.length > 0;

  const closeEditor = useCallback(() => setEditing(null), []);

  useEffect(() => {
    if (!isVisible) closeEditor();
  }, [isVisible, closeEditor]);

  const setTags = (update: (tags: Array<string>) => Array<string>) =>
    setSearchCriteria((prev) => ({ ...prev, tags: update(prev.tags) }));

  const changeCondition = (next: RuleCondition) => {
    if (!editing) return;
    setEditing({ ...editing, condition: next });
    const term = conditionQuery(next);
    if (editing.index !== null && term) setTags((all) => all.map((tag, i) => (i === editing.index ? term : tag)));
  };

  const addCondition = () => {
    const term = editing && conditionQuery(editing.condition);
    if (!term) return;
    setTags((all) => [...all, term]);
    closeEditor();
  };

  const removeCondition = () => {
    if (editing && editing.index !== null) setTags((all) => all.filter((_, i) => i !== editing.index));
    closeEditor();
  };

  const clearAll = () => {
    setSearchCriteria({ tags: [], text: '' });
    closeEditor();
  };

  const renderPill = (index: number) => {
    const { conditions, editable } = infos[index];
    const condition = editable ? conditions[0] : null;
    return (
      <Pill
        key={`${index}:${tags[index]}`}
        tooltip={conditions.length > 0 ? conditions.map((item) => conditionSentence(t, item)).join(' · ') : tags[index]}
        onClick={condition ? (anchor) => setEditing({ index, condition, anchor }) : undefined}
        onRemove={() => setTags((all) => all.filter((_, i) => i !== index))}
      >
        {conditions.length > 0 ? (
          conditions.map((item, position) => (
            <Fragment key={position}>
              {position > 0 && <span className="text-text-tertiary shrink-0">·</span>}
              <ConditionText t={t} condition={item} />
            </Fragment>
          ))
        ) : (
          <span className="text-text-primary font-medium truncate min-w-0">{tags[index]}</span>
        )}
      </Pill>
    );
  };

  return (
    <>
      <AnimatePresence initial={false}>
        {isVisible && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.15, ease: 'easeOut' }}
            className="shrink-0 overflow-hidden border-b border-surface"
          >
            <div className="px-3 py-2 flex items-start gap-3">
              <div className="flex-1 min-w-0 flex flex-wrap items-center gap-x-2 gap-y-1.5">
                {groups.map((group) => (
                  <div key={group.join(',')} className="flex items-center gap-1.5 min-w-0">
                    {group.map((index, position) => (
                      <Fragment key={index}>
                        {position > 0 && <span className="text-xs text-text-tertiary">{t('library.filters.or')}</span>}
                        {renderPill(index)}
                      </Fragment>
                    ))}
                  </div>
                ))}
                <button
                  onClick={(e) =>
                    setEditing({
                      index: null,
                      condition: newCondition(),
                      anchor: e.currentTarget.getBoundingClientRect(),
                    })
                  }
                  className="h-7 w-7 rounded-full flex items-center justify-center text-text-secondary hover:text-text-primary hover:bg-surface"
                  data-tooltip={t('library.smartAlbum.addRule')}
                >
                  <Plus size={14} />
                </button>
              </div>
              <div className="flex items-center gap-1 shrink-0">
                <button
                  onClick={() => openSmartAlbumEditor({ rule: currentViewRule() })}
                  className="h-7 px-2.5 rounded-full flex items-center gap-1.5 text-xs text-text-secondary hover:text-text-primary hover:bg-surface"
                >
                  <BookmarkPlus size={14} />
                  {t('library.smartAlbum.save')}
                </button>
                <button
                  onClick={clearAll}
                  className="h-7 px-2.5 rounded-full text-xs text-text-secondary hover:text-text-primary hover:bg-surface"
                >
                  {t('library.filters.clearAll')}
                </button>
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
      {editing && (
        <ConditionPopover
          editing={editing}
          onChange={changeCondition}
          onAdd={addCondition}
          onRemove={removeCondition}
          onClose={closeEditor}
        />
      )}
    </>
  );
}
