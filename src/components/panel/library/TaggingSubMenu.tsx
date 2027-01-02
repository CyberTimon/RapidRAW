import { useState } from 'react';
import { Check, ChevronDown, ImageSparkles, Loader2, type LucideIcon } from 'lucide-react';
import { motion, AnimatePresence, Variants } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import Chip from '../../ui/Chip';
import Shortcut from '../../ui/Shortcut';
import Text from '../../ui/Text';
import { TextVariants } from '../../../types/typography';
import {
  activeKeywordSet,
  activeKeywordSetIndex,
  openKeywordSets,
  rememberKeyword,
  setActiveKeywordSet,
  toggleKeyword,
  useKeywordUsage,
} from '../../../store/useOrganizeStore';
import { suggestKeywords, useAutoSuggestions, useKeywordSuggestions } from '../../../store/useKeywordSuggestions';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useShortcuts } from '../../../hooks/useShortcuts';
import { actionFor, comboMapFor } from '../../../utils/keyboardUtils';
import {
  KEYWORD_SET_SHORTCUTS,
  KeywordChange,
  KeywordPath,
  hasKeyword,
  keywordKey,
  keywordLabel,
  keywordLeaf,
} from '../../../utils/keywords';
import KeywordField from './KeywordField';
import KeywordSuggestionChips from './KeywordSuggestionChips';

interface TaggingSubMenuProps {
  paths: string[];
  onKeywordsChanged: (paths: string[], change: KeywordChange) => Promise<boolean>;
  appSettings: any;
  hideContextMenu: () => void;
}

const tagVariants: Variants = {
  visible: { opacity: 1, scale: 1, transition: { type: 'spring', stiffness: 500, damping: 30 } },
  exit: { opacity: 0, scale: 0.8, transition: { duration: 0.15 } },
};

const SET_ACTION = 'keyword_set_';

const rowClass =
  'flex items-center justify-between gap-2 px-1 py-1 rounded-sm text-xs font-medium hover:bg-card-active hover:text-text-primary';

const setKeywordFor = (event: KeyboardEvent) => {
  const { appSettings, osPlatform } = useSettingsStore.getState();
  const action = actionFor(event, comboMapFor('photo', appSettings?.keybinds, osPlatform), osPlatform);
  if (!action?.startsWith(SET_ACTION)) return null;
  return activeKeywordSet().keywords[Number(action.slice(SET_ACTION.length)) - 1] ?? null;
};

function ActionRow({
  icon: Icon,
  iconClassName,
  label,
  disabled = false,
  onClick,
}: {
  icon: LucideIcon;
  iconClassName?: string;
  label: string;
  disabled?: boolean;
  onClick(): void;
}) {
  return (
    <button
      className={clsx(
        'w-full text-left px-3 py-1.5 text-sm rounded-md flex items-center gap-3 transition-colors duration-150',
        disabled ? 'text-text-secondary cursor-not-allowed' : 'text-text-primary hover:bg-menu-hover',
      )}
      disabled={disabled}
      onClick={onClick}
      role="menuitem"
    >
      <Icon size={16} className={iconClassName} />
      <span>{label}</span>
    </button>
  );
}

export default function TaggingSubMenu({ paths, onKeywordsChanged, hideContextMenu }: TaggingSubMenuProps) {
  const { t } = useTranslation();
  const shortcutFor = useShortcuts();
  const { usage, total, full: keywords } = useKeywordUsage(paths);
  const keywordSets = useSettingsStore((state) => state.appSettings?.keywordSets);
  const activeSetIndex = useSettingsStore((state) => state.appSettings?.activeKeywordSet ?? 0);
  const [isPickingSet, setIsPickingSet] = useState(false);
  const { suggestions, isLoading: isSuggesting, isRequested, isEmpty } = useKeywordSuggestions(paths);
  const canSuggest = !suggestions || (isEmpty && !isRequested);

  useAutoSuggestions(paths, 'menu');

  const handleAddKeywords = async (list: Array<KeywordPath>) => {
    const missing = list.filter((keyword) => keyword.length > 0 && !hasKeyword(keywords, keyword));
    if (missing.length === 0) return true;
    const changed = await onKeywordsChanged(paths, { add: missing });
    if (changed) missing.forEach(rememberKeyword);
    return changed;
  };

  const handleAddKeyword = (keyword: KeywordPath) => handleAddKeywords([keyword]);

  const handleAcceptSuggestion = async (keyword: KeywordPath, targets: Array<string>) => {
    if (targets.length === paths.length) return handleAddKeyword(keyword);
    const changed = await onKeywordsChanged(targets, { add: [keyword] });
    if (changed) rememberKeyword(keyword);
    return changed;
  };

  const handleRemoveKeyword = (keyword: KeywordPath) => onKeywordsChanged(paths, { remove: [keyword] });

  const handleShortcut = (event: React.KeyboardEvent) => {
    const keyword = setKeywordFor(event.nativeEvent);
    if (!keyword?.length) return;
    event.preventDefault();
    event.stopPropagation();
    void toggleKeyword(keyword, paths);
  };

  const sets = keywordSets ?? [];
  const keywordSet = activeKeywordSet();
  const slotKeywords = keywordSet.keywords
    .map((keyword, index) => ({ keyword, slot: index + 1 }))
    .filter(({ keyword }) => keyword.length > 0);

  return (
    <div
      className="bg-surface/95 p-1.5 w-64 text-text-primary rounded-lg"
      onClick={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
      onKeyDownCapture={handleShortcut}
    >
      <div className="mb-2">
        <div className="flex flex-wrap gap-1 p-1 bg-surface rounded-md min-h-[32px] items-center">
          <AnimatePresence>
            {usage.length > 0 ? (
              usage.map(({ path, count }) => {
                const partial = count < total;
                return (
                  <motion.div
                    key={keywordKey(path)}
                    layout
                    variants={tagVariants}
                    initial={false}
                    animate="visible"
                    exit="exit"
                    className={clsx('min-w-0', partial && 'cursor-pointer')}
                    onClick={partial ? () => void handleAddKeyword(path) : undefined}
                  >
                    <Chip
                      className={
                        partial
                          ? 'bg-bg-primary text-text-secondary! hover:text-text-primary! outline-1 outline-dashed -outline-offset-1 outline-text-tertiary/50'
                          : undefined
                      }
                      tooltip={
                        partial
                          ? t('library.keywording.partialTooltip', { keyword: keywordLabel(path), fits: count, total })
                          : keywordLabel(path)
                      }
                      removeLabel={t('library.keywording.remove', { keyword: keywordLabel(path) })}
                      onRemove={() => void handleRemoveKeyword(path)}
                    >
                      {keywordLeaf(path)}
                      {partial && <span className="ml-1 text-text-tertiary tabular-nums">{`${count}/${total}`}</span>}
                    </Chip>
                  </motion.div>
                );
              })
            ) : (
              <motion.span
                key="no-keywords-placeholder"
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
                transition={{ duration: 0.2 }}
                className="p-1 select-none"
              >
                <Text variant={TextVariants.small} className="italic">
                  {t('library.keywording.none')}
                </Text>
              </motion.span>
            )}
          </AnimatePresence>
        </div>
      </div>

      <KeywordField
        autoFocus
        className="mb-2 w-full bg-surface border border-border-color rounded-md pl-2 pr-1 py-1.5"
        inputClassName="text-sm"
        onSubmit={handleAddKeyword}
        onSubmitList={handleAddKeywords}
        onEscape={hideContextMenu}
        placeholder={t('library.keywording.placeholder')}
        addLabel={t('library.keywording.add')}
      />

      <KeywordSuggestionChips
        className="mb-2 px-1"
        paths={paths}
        existing={keywords}
        onAccept={handleAcceptSuggestion}
      />

      <div className="mb-1">
        <button
          onClick={() => setIsPickingSet((open) => !open)}
          className="w-full flex items-center justify-between gap-2 px-1 py-1 rounded-sm text-xs font-semibold text-text-primary hover:bg-card-active"
          aria-expanded={isPickingSet}
        >
          <span className="truncate">
            {keywordSet.name || t('library.keywording.setName', { number: activeKeywordSetIndex() + 1 })}
          </span>
          <ChevronDown
            size={12}
            className={clsx('shrink-0 text-text-secondary transition-transform', isPickingSet && 'rotate-180')}
          />
        </button>
        <div className="flex flex-col">
          {isPickingSet ? (
            <>
              {sets.map((set, index) => (
                <button
                  key={index}
                  onClick={() => {
                    setActiveKeywordSet(index);
                    setIsPickingSet(false);
                  }}
                  className={clsx(rowClass, 'text-text-secondary')}
                >
                  <span className="truncate">{set.name || t('library.keywording.setName', { number: index + 1 })}</span>
                  {index === Math.min(activeSetIndex, sets.length - 1) && <Check size={12} className="shrink-0" />}
                </button>
              ))}
              <button
                onClick={() => {
                  hideContextMenu();
                  openKeywordSets();
                }}
                className={clsx(rowClass, 'text-text-secondary')}
              >
                <span className="truncate">{t('library.keywording.editSets')}</span>
              </button>
            </>
          ) : (
            slotKeywords.map(({ keyword, slot }) => (
              <button
                key={keywordKey(keyword)}
                onClick={() => void toggleKeyword(keyword, paths)}
                className={clsx(
                  rowClass,
                  hasKeyword(keywords, keyword) ? 'bg-card-active text-text-primary' : 'text-text-secondary',
                )}
                data-tooltip={keywordLabel(keyword)}
              >
                <span className="truncate">{keywordLeaf(keyword)}</span>
                {slot <= KEYWORD_SET_SHORTCUTS && (
                  <Shortcut keys={shortcutFor(`keyword_set_${slot}`)['data-shortcut']} />
                )}
              </button>
            ))
          )}
        </div>
      </div>

      {canSuggest && (
        <>
          <div className="h-px bg-text-secondary/20 my-1 mx-2" />
          <ActionRow
            icon={isSuggesting ? Loader2 : ImageSparkles}
            iconClassName={isSuggesting ? 'animate-spin' : undefined}
            label={t('library.keywording.suggest')}
            disabled={isSuggesting}
            onClick={() => void suggestKeywords(paths, 'menu')}
          />
        </>
      )}
    </div>
  );
}
