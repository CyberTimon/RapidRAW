import React, { useState, useEffect, useRef, useMemo, useCallback } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import clsx from 'clsx';
import { motion, AnimatePresence } from 'framer-motion';
import { Search, X, SlidersHorizontal, HelpCircle } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { ParseKeys } from 'i18next';
import { useShallow } from 'zustand/react/shallow';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { SortCriteria, SortDirection } from '../../../types/library';
import {
  LibraryViewMode,
  ExifOverlay,
  GroupingMode,
  ThumbnailSize,
  ThumbnailAspectRatio,
} from '../../../types/settings';
import Button from '../../ui/Button';
import Switch from '../../ui/Switch';
import Shortcut from '../../ui/Shortcut';
import Dropdown from '../../ui/Dropdown';
import SegmentedControl from '../../ui/SegmentedControl';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useUIStore } from '../../../store/useUIStore';
import { splitPills } from '../../../utils/libraryFilter';
import { RULE_FIELDS, RuleCondition, conditionQuery, newCondition } from '../../../utils/smartRules';
import { useShortcut } from '../../../hooks/useShortcuts';
import { Invokes } from '../../../types/invokes';
import { CompletionItem } from '../../../types/organize';
import {
  ColorLabelFilter,
  RatingSegmentedSwitch,
  SIZE_GLYPHS,
  SortOrderButton,
  ViewOptionSection,
} from './ViewOptionControls';
import { ALL_COLORS, useFilterPills } from '../QuickFilter';
import { ConditionPopover } from './FilterPills';

const FILE_TYPE_PILLS = ['type:raw', '-type:raw'];
const EDITED_PILLS = ['edited:yes', 'edited:no'];
const FLAG_PILLS = ['flag:pick', '-flag:reject', 'flag:reject', 'flag:none'];

function DropdownMenu({ buttonContent, buttonTitle, children, contentClassName = 'w-56' }: any) {
  const [isOpen, setOpen] = useState(false);
  const dropdownRef = useRef<any>(null);

  useEffect(() => {
    if (!isOpen) return;
    const handleClickOutside = (event: any) => {
      if (dropdownRef.current && !dropdownRef.current.contains(event.target)) {
        setOpen(false);
      }
    };
    document.addEventListener('mousedown', handleClickOutside);
    return () => document.removeEventListener('mousedown', handleClickOutside);
  }, [isOpen]);

  return (
    <div className="relative" ref={dropdownRef}>
      <Button
        aria-expanded={isOpen}
        aria-haspopup="true"
        className="h-12 w-12 bg-surface text-text-primary shadow-none p-0 flex items-center justify-center"
        onClick={() => setOpen(!isOpen)}
        data-tooltip={buttonTitle}
      >
        {buttonContent}
      </Button>
      <AnimatePresence>
        {isOpen && (
          <motion.div
            className={`absolute right-0 mt-2 ${contentClassName} origin-top-right z-50`}
            initial={{ opacity: 0, scale: 0.95 }}
            animate={{ opacity: 1, scale: 1 }}
            exit={{ opacity: 0, scale: 0.95 }}
            transition={{ duration: 0.1, ease: 'easeOut' }}
          >
            <div
              className="bg-surface/90 backdrop-blur-md rounded-lg shadow-xl"
              role="menu"
              aria-orientation="vertical"
            >
              {children}
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

const KEYWORD_FIELDS = new Set(['kw', 'keyword', 'tag']);
const BOOLEAN_COMPLETIONS: Record<string, Array<{ value: string; detail: ParseKeys }>> = {
  dup: [
    { value: 'yes', detail: 'library.duplicates.search.yes' },
    { value: 'no', detail: 'library.duplicates.search.no' },
  ],
};
const COMPLETION_TOKEN = /(^|\s)(-?)([a-z]+):([^\s"]*)$/i;
const COMPLETION_DELAY_MS = 120;
const MAX_COMPLETIONS = 8;
const FILTER_FIELDS = RULE_FIELDS.map((field) => field.id).filter((id) => id !== 'text');

const completionValue = (field: string, item: CompletionItem) => {
  const value =
    KEYWORD_FIELDS.has(field.toLowerCase()) && item.detail
      ? [...item.detail.split(' › '), item.value].join('>')
      : item.value;
  return /[\s()"<>=:]|^-/.test(value) ? `"${value.replace(/"/g, '')}"` : value;
};

export function SearchInput() {
  const { t } = useTranslation();
  const searchShortcut = useShortcut('focus_search');
  const { searchCriteria, setSearchCriteria } = useLibraryStore(
    useShallow((state) => ({
      searchCriteria: state.searchCriteria,
      setSearchCriteria: state.setSearchCriteria,
    })),
  );
  const [isSearchActive, setIsSearchActive] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const { tags, text } = searchCriteria;
  const searchFocusRequest = useUIStore((state) => state.searchFocusRequest);
  const lastSearchFocusRequest = useRef(searchFocusRequest);
  const barRef = useRef<HTMLDivElement>(null);
  const fieldsRef = useRef<HTMLDivElement>(null);
  const [completions, setCompletions] = useState<Array<CompletionItem>>([]);
  const [completionIndex, setCompletionIndex] = useState(0);
  const [completionRect, setCompletionRect] = useState<DOMRect | null>(null);
  const [fieldIndex, setFieldIndex] = useState(-1);
  const [fieldsRect, setFieldsRect] = useState<DOMRect | null>(null);
  const [newRule, setNewRule] = useState<{ condition: RuleCondition; anchor: DOMRect } | null>(null);

  const [contentWidth, setContentWidth] = useState(0);

  const completionToken = useMemo(() => {
    const match = text.match(COMPLETION_TOKEN);
    if (!match) return null;
    return {
      start: (match.index ?? 0) + match[1].length,
      negated: match[2],
      field: match[3],
      prefix: match[4],
    };
  }, [text]);

  useEffect(() => {
    setCompletions([]);
    if (!completionToken) return;
    let cancelled = false;
    const field = completionToken.field.toLowerCase();
    const prefix = completionToken.prefix.toLocaleLowerCase();
    const request = (): Promise<Array<CompletionItem>> => {
      if (BOOLEAN_COMPLETIONS[field]) {
        return Promise.resolve(
          BOOLEAN_COMPLETIONS[field]
            .filter((item) => item.value.startsWith(prefix))
            .map((item) => ({ value: item.value, detail: t(item.detail) })),
        );
      }
      return invoke<Array<CompletionItem>>(Invokes.LibraryComplete, { field, prefix: completionToken.prefix });
    };
    const timer = setTimeout(() => {
      request()
        .then((items) => {
          if (cancelled) return;
          setCompletions(items.slice(0, MAX_COMPLETIONS));
          setCompletionIndex(0);
          if (barRef.current) setCompletionRect(barRef.current.getBoundingClientRect());
        })
        .catch((err) => console.error('Search completion failed:', err));
    }, COMPLETION_DELAY_MS);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [completionToken?.field, completionToken?.prefix, t]);

  const acceptCompletion = (item: CompletionItem) => {
    if (!completionToken) return;
    const term = `${completionToken.negated}${completionToken.field}:${completionValue(completionToken.field, item)}`;
    const before = text.slice(0, completionToken.start);
    setCompletions([]);
    if (!before.trim()) {
      setSearchCriteria((prev) => ({ ...prev, tags: [...prev.tags, term], text: '' }));
    } else {
      setSearchCriteria((prev) => ({ ...prev, text: `${before}${term} ` }));
    }
    inputRef.current?.focus();
  };

  const showFields = fieldsRect !== null && !text && !newRule;

  const closeRule = useCallback(() => setNewRule(null), []);

  const addRule = () => {
    const term = newRule && conditionQuery(newRule.condition);
    if (!term) return;
    setSearchCriteria((prev) => ({ ...prev, tags: [...prev.tags, term] }));
    closeRule();
  };

  const openRule = (field: string) => {
    if (barRef.current) setNewRule({ condition: newCondition(field), anchor: barRef.current.getBoundingClientRect() });
  };

  useEffect(() => {
    if (isSearchActive) {
      inputRef.current?.focus();
    }
  }, [isSearchActive]);

  useEffect(() => {
    if (searchFocusRequest === lastSearchFocusRequest.current) return;
    lastSearchFocusRequest.current = searchFocusRequest;
    setIsSearchActive(true);
    inputRef.current?.focus();
  }, [searchFocusRequest]);

  useEffect(() => {
    function handleClickOutside(event: any) {
      if (containerRef.current && !containerRef.current.contains(event.target) && !text) {
        setIsSearchActive(false);
      }
    }
    document.addEventListener('mousedown', handleClickOutside);
    return () => {
      document.removeEventListener('mousedown', handleClickOutside);
    };
  }, [text]);

  useEffect(() => {
    if (contentRef.current) {
      const timer = setTimeout(() => {
        if (contentRef.current) {
          setContentWidth(contentRef.current.scrollWidth);
        }
      }, 0);
      return () => clearTimeout(timer);
    }
  }, [text, isSearchActive]);

  const handleInputChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    setSearchCriteria((prev) => ({ ...prev, text: e.target.value }));
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (showFields) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        const last = FILTER_FIELDS.length - 1;
        const next =
          e.key === 'ArrowDown' ? (fieldIndex >= last ? 0 : fieldIndex + 1) : fieldIndex <= 0 ? last : fieldIndex - 1;
        setFieldIndex(next);
        fieldsRef.current?.children[next]?.scrollIntoView({ block: 'nearest' });
        return;
      }
      if (e.key === 'Enter' && fieldIndex >= 0) {
        e.preventDefault();
        openRule(FILTER_FIELDS[fieldIndex]);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        inputRef.current?.blur();
        return;
      }
    }
    if (completions.length > 0) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        const step = e.key === 'ArrowDown' ? 1 : -1;
        setCompletionIndex((index) => (index + step + completions.length) % completions.length);
        return;
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault();
        acceptCompletion(completions[completionIndex] ?? completions[0]);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setCompletions([]);
        return;
      }
    }
    if ((e.key === 'Enter' || e.key === ',') && text.trim()) {
      e.preventDefault();
      setSearchCriteria((prev) => ({
        ...prev,
        tags: [...prev.tags, ...splitPills(text)],
        text: '',
      }));
    }
  };

  const clearText = () => {
    setSearchCriteria((prev) => ({ ...prev, text: '' }));
    setIsSearchActive(false);
    inputRef.current?.blur();
  };

  const isActive = isSearchActive || !!text || !!newRule;
  const placeholderText =
    tags.length > 0 ? t('library.header.search.addFilterOrSearch') : t('library.header.search.searchOrQuery');

  const INACTIVE_WIDTH = 48;
  const PADDING_AND_ICONS_WIDTH = 100;
  const MAX_WIDTH = 680;

  const calculatedWidth = Math.min(MAX_WIDTH, contentWidth + PADDING_AND_ICONS_WIDTH);

  return (
    <>
      <motion.div
        ref={barRef}
        animate={{ width: isActive ? calculatedWidth : INACTIVE_WIDTH }}
        className="relative flex items-center bg-surface rounded-md h-12 overflow-hidden"
        initial={false}
        transition={{ type: 'spring', stiffness: 400, damping: 35 }}
        onClick={() => inputRef.current?.focus()}
      >
        <button
          className="h-12 w-12 flex items-center justify-center text-text-primary z-10 shrink-0 bg-surface outline-hidden"
          onClick={(e) => {
            e.stopPropagation();
            if (!isActive) setIsSearchActive(true);
            inputRef.current?.focus();
          }}
          data-tooltip={t('library.header.search.tooltipSearchFilter')}
          {...searchShortcut}
        >
          <Search className="w-4 h-4" />
        </button>
        <div
          className="flex-1 min-w-0 h-full overflow-hidden flex items-center pl-1"
          style={{ opacity: isActive ? 1 : 0, pointerEvents: isActive ? 'auto' : 'none', transition: 'opacity 0.2s' }}
        >
          <div ref={contentRef} className="flex items-center gap-2 h-full flex-nowrap min-w-[250px] pr-2">
            <input
              className="grow w-full h-full bg-transparent text-text-primary placeholder-text-secondary border-none focus:outline-hidden min-w-[150px]"
              onBlur={() => {
                setCompletions([]);
                setFieldsRect(null);
                if (!text) setIsSearchActive(false);
              }}
              onChange={handleInputChange}
              onFocus={() => {
                setIsSearchActive(true);
                setFieldIndex(-1);
                if (barRef.current) setFieldsRect(barRef.current.getBoundingClientRect());
              }}
              onKeyDown={handleKeyDown}
              placeholder={placeholderText}
              ref={inputRef}
              type="text"
              value={text}
            />
          </div>
        </div>
        <div
          className="shrink-0 flex items-center gap-1 pr-2 bg-surface z-10"
          style={{ opacity: isActive ? 1 : 0, pointerEvents: isActive ? 'auto' : 'none', transition: 'opacity 0.2s' }}
        >
          <div
            className="p-1.5 rounded-md text-text-secondary hover:text-text-primary transition-colors cursor-help shrink-0 outline-hidden"
            data-tooltip={t('library.header.search.tooltipAdvancedQueries')}
          >
            <HelpCircle size={16} />
          </div>
          {text && (
            <button
              onMouseDown={(e) => e.preventDefault()}
              onClick={clearText}
              className="p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-bg-primary shrink-0 outline-hidden"
              data-tooltip={t('library.header.search.tooltipClearSearch')}
            >
              <X className="h-5 w-5" />
            </button>
          )}
        </div>
        {completions.length > 0 &&
          completionToken &&
          completionRect &&
          createPortal(
            <div
              role="listbox"
              className="fixed z-60 bg-surface/95 backdrop-blur-md rounded-lg shadow-xl p-1"
              style={{
                left: completionRect.left,
                top: completionRect.bottom + 6,
                width: Math.min(completionRect.width, 420),
              }}
              onMouseDown={(e) => e.preventDefault()}
            >
              {completions.map((item, index) => (
                <button
                  key={`${item.value}\u001f${item.detail}`}
                  role="option"
                  aria-selected={index === completionIndex}
                  onMouseEnter={() => setCompletionIndex(index)}
                  onClick={() => acceptCompletion(item)}
                  className={clsx(
                    'w-full flex items-center gap-2 px-2 py-1.5 rounded-md text-left text-sm',
                    index === completionIndex ? 'bg-menu-hover' : 'hover:bg-menu-hover',
                  )}
                >
                  <span className="truncate text-text-primary font-medium">{item.value}</span>
                  {item.detail && (
                    <span className="truncate text-text-tertiary ml-auto pl-3 text-xs">{item.detail}</span>
                  )}
                </button>
              ))}
            </div>,
            document.body,
          )}
      </motion.div>
      {createPortal(
        <AnimatePresence>
          {showFields && (
            <motion.div
              className="fixed z-60 origin-top-right"
              style={{ right: window.innerWidth - fieldsRect.right, top: fieldsRect.bottom + 6 }}
              initial={{ opacity: 0, scale: 0.95 }}
              animate={{ opacity: 1, scale: 1 }}
              exit={{ opacity: 0, scale: 0.95 }}
              transition={{ duration: 0.1, ease: 'easeOut' }}
              onMouseDown={(e) => e.preventDefault()}
            >
              <div
                ref={fieldsRef}
                role="listbox"
                className="bg-surface/95 backdrop-blur-md rounded-lg shadow-xl p-2 w-max min-w-56 max-h-80 overflow-y-auto"
                onMouseLeave={() => setFieldIndex(-1)}
              >
                {FILTER_FIELDS.map((field, index) => (
                  <button
                    key={field}
                    role="option"
                    aria-selected={index === fieldIndex}
                    onMouseEnter={() => setFieldIndex(index)}
                    onClick={() => openRule(field)}
                    className={clsx(
                      'w-full text-left px-3 py-2 text-sm rounded-md flex items-center gap-3 justify-between',
                      'text-text-primary transition-colors duration-150',
                      index === fieldIndex && 'bg-menu-hover',
                    )}
                  >
                    <span>{t(`library.smartAlbum.fields.${field}` as ParseKeys)}</span>
                    <Shortcut keys={`${field}:`} className="ms-3" />
                  </button>
                ))}
              </div>
            </motion.div>
          )}
        </AnimatePresence>,
        document.body,
      )}
      {newRule && (
        <ConditionPopover
          editing={{ index: null, ...newRule }}
          align="end"
          onChange={(condition) => setNewRule({ ...newRule, condition })}
          onAdd={addRule}
          onRemove={closeRule}
          onClose={closeRule}
        />
      )}
    </>
  );
}

const groupingOptionKeys = [
  { key: 'off' as GroupingMode, labelKey: 'library.header.viewOptions.groupOff' as const },
  { key: 'raw' as GroupingMode, labelKey: 'library.header.viewOptions.groupPreferRaw' as const },
  { key: 'jpeg' as GroupingMode, labelKey: 'library.header.viewOptions.groupPreferJpeg' as const },
];

interface ViewOptionsDropdownProps {
  libraryViewMode: LibraryViewMode;
  onSelectSize: (id: ThumbnailSize) => void;
  onSelectAspectRatio: (id: ThumbnailAspectRatio) => void;
  onLibraryRefresh?: () => void;
  setLibraryViewMode: (mode: LibraryViewMode) => void;
  thumbnailSize: ThumbnailSize;
  thumbnailAspectRatio: ThumbnailAspectRatio;
  thumbnailSizeOptions: Array<{ id: ThumbnailSize; size: number }>;
  thumbnailAspectRatioOptions: Array<{ id: ThumbnailAspectRatio; label: string }>;
  sortOptions: Array<{ key: string; label: string; disabled?: boolean }>;
}

export function ViewOptionsDropdown({
  libraryViewMode,
  onSelectSize,
  onSelectAspectRatio,
  onLibraryRefresh,
  setLibraryViewMode,
  thumbnailSize,
  thumbnailAspectRatio,
  thumbnailSizeOptions,
  thumbnailAspectRatioOptions,
  sortOptions,
}: ViewOptionsDropdownProps) {
  const { t } = useTranslation();
  const { sortCriteria, setSortCriteria } = useLibraryStore(
    useShallow((state) => ({
      sortCriteria: state.sortCriteria,
      setSortCriteria: state.setSortCriteria,
    })),
  );

  const thumbnailSizeSwitchOptions = useMemo(
    () =>
      thumbnailSizeOptions.map((option, index) => ({
        id: option.id,
        label: `${option.size}px`,
        icon: SIZE_GLYPHS[index],
      })),
    [thumbnailSizeOptions],
  );

  const { appSettings, handleSettingsChange } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      handleSettingsChange: state.handleSettingsChange,
    })),
  );

  const groupingMode: GroupingMode = appSettings?.grouping ?? 'off';
  const requireMatchingExif = appSettings?.requireMatchingExif ?? false;

  const filters = useFilterPills();
  const lastClickedColor = useRef<string | null>(null);
  const chosen = (pills: Array<string>) => {
    const active = pills.filter(filters.isOn);
    return active.length === 0 ? '' : active.length === 1 ? active[0] : null;
  };

  const ratingFilterOptions = useMemo(
    () => [
      { value: 0, label: t('library.filters.rating.all') },
      { value: -1, label: t('library.filters.rating.unrated') },
    ],
    [t],
  );

  const fileTypeOptions = useMemo(
    () => [
      { id: '', label: t('library.filters.raw.all') },
      { id: FILE_TYPE_PILLS[0], label: t('library.filters.raw.rawOnly') },
      { id: FILE_TYPE_PILLS[1], label: t('library.filters.raw.nonRawOnly') },
    ],
    [t],
  );

  const editedOptions = useMemo(
    () => [
      { id: '', label: t('library.filters.edited.all') },
      { id: EDITED_PILLS[0], label: t('library.filters.edited.editedOnly') },
      { id: EDITED_PILLS[1], label: t('library.filters.edited.uneditedOnly') },
    ],
    [t],
  );

  const flagOptions = useMemo(
    () => [
      { id: '', label: t('library.filters.flag.all') },
      { id: FLAG_PILLS[0], label: t('library.filters.flag.picked') },
      { id: FLAG_PILLS[1], label: t('library.filters.flag.excludeRejected') },
      { id: FLAG_PILLS[2], label: t('library.filters.flag.rejected') },
    ],
    [t],
  );

  const metadataOptions = useMemo(
    () => [
      { id: ExifOverlay.Off, label: t('library.header.viewOptions.metadataOff') },
      { id: ExifOverlay.Hover, label: t('library.header.viewOptions.metadataHover') },
      { id: ExifOverlay.Always, label: t('library.header.viewOptions.metadataAlways') },
    ],
    [t],
  );

  return (
    <DropdownMenu
      buttonContent={
        <>
          <SlidersHorizontal className="w-8 h-8" />
          {filters.tags.length > 0 && <div className="absolute top-1 right-1 bg-accent rounded-full w-2.5 h-2.5" />}
        </>
      }
      buttonTitle={t('library.header.viewOptions.title')}
      contentClassName="library-view-options-menu w-[840px]"
    >
      <div className="library-view-options-content flex">
        <div className="library-view-options-section w-1/2 py-4 px-2 border-r border-border-color space-y-5">
          <ViewOptionSection
            title={t('library.header.viewOptions.sortBy')}
            action={
              <SortOrderButton
                order={sortCriteria.order}
                onToggle={() =>
                  setSortCriteria((prev: SortCriteria) => ({
                    ...prev,
                    order: prev.order === SortDirection.Ascending ? SortDirection.Descending : SortDirection.Ascending,
                  }))
                }
              />
            }
          >
            <Dropdown
              options={sortOptions.map((opt) => ({ value: opt.key, label: opt.label, disabled: opt.disabled }))}
              value={sortCriteria.key}
              onChange={(val) => setSortCriteria((prev: SortCriteria) => ({ ...prev, key: val }))}
              triggerClassName="bg-bg-primary w-full"
            />
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.thumbnailSize')}>
            <SegmentedControl
              tone="subtle"
              options={thumbnailSizeSwitchOptions}
              value={thumbnailSize}
              onChange={onSelectSize}
              iconOnly
            />
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.thumbnailFit')}>
            <SegmentedControl
              tone="subtle"
              options={thumbnailAspectRatioOptions}
              value={thumbnailAspectRatio}
              onChange={onSelectAspectRatio}
            />
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.displayMode')}>
            <SegmentedControl
              tone="subtle"
              options={[
                { id: LibraryViewMode.Flat, label: t('library.header.viewOptions.currentFolder') },
                { id: LibraryViewMode.Recursive, label: t('library.header.viewOptions.recursive') },
              ]}
              value={libraryViewMode}
              onChange={async (val) => {
                setLibraryViewMode(val);
                if (appSettings) {
                  await handleSettingsChange({ ...appSettings, libraryViewMode: val });
                  onLibraryRefresh?.();
                }
              }}
            />
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.showMetadata')}>
            <SegmentedControl
              tone="subtle"
              options={metadataOptions}
              value={appSettings?.exifOverlay || ExifOverlay.Off}
              onChange={(val) => handleSettingsChange({ ...appSettings!, exifOverlay: val })}
            />
          </ViewOptionSection>
        </div>

        <div className="library-view-options-section w-1/2 py-4 px-2 space-y-5">
          <ViewOptionSection title={t('library.header.viewOptions.filterByRating')}>
            <RatingSegmentedSwitch
              rating={filters.ratingValue}
              operator={filters.operator}
              onOperatorChange={filters.setOperator}
              onChange={(value) => filters.setRating(value === 0 ? null : value, filters.operator)}
              ratingFilterOptions={ratingFilterOptions}
            />
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.filterByFileType')}>
            <SegmentedControl
              tone="subtle"
              options={fileTypeOptions}
              value={chosen(FILE_TYPE_PILLS)}
              onChange={(pill) => filters.choose(FILE_TYPE_PILLS, pill ? [pill] : [])}
            />
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.filterByEdited')}>
            <SegmentedControl
              tone="subtle"
              options={editedOptions}
              value={chosen(EDITED_PILLS)}
              onChange={(pill) => filters.choose(EDITED_PILLS, pill ? [pill] : [])}
            />
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.filterByFlag')}>
            <SegmentedControl
              tone="subtle"
              options={flagOptions}
              value={chosen(FLAG_PILLS)}
              onChange={(pill) => filters.choose(FLAG_PILLS, pill ? [pill] : [])}
            />
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.groupRawJpeg')}>
            <SegmentedControl
              tone="subtle"
              options={groupingOptionKeys.map((o) => ({ id: o.key, label: t(o.labelKey) }))}
              value={groupingMode}
              onChange={async (val) => {
                if (appSettings) {
                  await handleSettingsChange({ ...appSettings, grouping: val });
                }
              }}
            />
            <AnimatePresence initial={false}>
              {groupingMode !== 'off' && (
                <motion.div
                  initial={{ opacity: 0, height: 0 }}
                  animate={{ opacity: 1, height: 'auto' }}
                  exit={{ opacity: 0, height: 0 }}
                  transition={{ duration: 0.2, ease: 'easeInOut' }}
                  className="overflow-hidden"
                >
                  <div className="pt-2 space-y-2 px-1">
                    <Switch
                      checked={!requireMatchingExif}
                      id="group-ignore-metadata-toggle"
                      label={t('library.header.viewOptions.groupIgnoreMetadata')}
                      onChange={async (checked) => {
                        if (appSettings) {
                          await handleSettingsChange({ ...appSettings, requireMatchingExif: !checked });
                          onLibraryRefresh?.();
                        }
                      }}
                      trackClassName="bg-surface"
                    />
                    <Switch
                      checked={appSettings?.groupEditedFiles ?? true}
                      id="group-edited-files-toggle"
                      label={t('library.header.viewOptions.groupEditedFiles')}
                      onChange={async (checked) => {
                        if (appSettings) {
                          await handleSettingsChange({ ...appSettings, groupEditedFiles: checked });
                          onLibraryRefresh?.();
                        }
                      }}
                      trackClassName="bg-surface"
                    />
                    <Switch
                      checked={appSettings?.deleteGroupedFiles ?? false}
                      id="delete-grouped-files-toggle"
                      label={t('library.header.viewOptions.deleteGroupedFiles')}
                      onChange={async (checked) => {
                        if (appSettings) {
                          await handleSettingsChange({ ...appSettings, deleteGroupedFiles: checked });
                        }
                      }}
                      trackClassName="bg-surface"
                    />
                  </div>
                </motion.div>
              )}
            </AnimatePresence>
          </ViewOptionSection>

          <ViewOptionSection title={t('library.header.viewOptions.filterByColorLabel')} bodyClassName="px-3">
            <ColorLabelFilter
              value={ALL_COLORS.map((color) => color.name).filter((name) => filters.isOn(`label:${name}`))}
              lastClicked={lastClickedColor}
              onChange={(colors) =>
                filters.choose(
                  ALL_COLORS.map((color) => `label:${color.name}`),
                  colors.map((name) => `label:${name}`),
                )
              }
            />
          </ViewOptionSection>
        </div>
      </div>
    </DropdownMenu>
  );
}
