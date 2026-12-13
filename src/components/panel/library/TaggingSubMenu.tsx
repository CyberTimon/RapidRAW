import { useState, useEffect } from 'react';
import { Eraser, Loader2, Sparkles, type LucideIcon } from 'lucide-react';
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
  rememberKeyword,
  removeAiKeywords,
} from '../../../store/useOrganizeStore';
import { suggestKeywords, useKeywordSuggestions } from '../../../store/useKeywordSuggestions';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useShortcuts } from '../../../hooks/useShortcuts';
import {
  KeywordChange,
  KeywordPath,
  hasKeyword,
  keywordKey,
  keywordLabel,
  keywordLeaf,
  sortKeywords,
} from '../../../utils/keywords';
import KeywordField from './KeywordField';
import KeywordSuggestionChips from './KeywordSuggestionChips';

interface TaggingSubMenuProps {
  paths: string[];
  initialKeywords: Array<KeywordPath>;
  onKeywordsChanged: (paths: string[], change: KeywordChange) => Promise<boolean>;
  appSettings: any;
  hideContextMenu: () => void;
}

const tagVariants: Variants = {
  visible: { opacity: 1, scale: 1, transition: { type: 'spring', stiffness: 500, damping: 30 } },
  exit: { opacity: 0, scale: 0.8, transition: { duration: 0.15 } },
};

const SET_SLOTS = 9;

const anyAiKeywords = (paths: string[]) => {
  const wanted = new Set(paths);
  return useLibraryStore
    .getState()
    .imageList.some((image) => wanted.has(image.path) && (image.from_ai?.length ?? 0) > 0);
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
        'w-full text-left px-3 py-2 text-sm rounded-md flex items-center gap-3 transition-colors duration-150',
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

export default function TaggingSubMenu({
  paths,
  initialKeywords,
  onKeywordsChanged,
  hideContextMenu,
}: TaggingSubMenuProps) {
  const { t } = useTranslation();
  const shortcutFor = useShortcuts();
  const [keywords, setKeywords] = useState<Array<KeywordPath>>(initialKeywords);
  const [hasAiKeywords] = useState(() => anyAiKeywords(paths));
  const { suggestions, isLoading: isSuggesting, isRequested, isEmpty } = useKeywordSuggestions(paths);
  const canSuggest = !suggestions || (isEmpty && !isRequested);

  useEffect(() => {
    setKeywords(initialKeywords);
  }, [initialKeywords]);

  const handleAddKeywords = async (list: Array<KeywordPath>) => {
    const missing = list.filter((keyword) => keyword.length > 0 && !hasKeyword(keywords, keyword));
    if (missing.length === 0) return true;
    const changed = await onKeywordsChanged(paths, { add: missing });
    if (changed) {
      missing.forEach(rememberKeyword);
      setKeywords((current) => sortKeywords([...current, ...missing]));
    }
    return changed;
  };

  const handleAddKeyword = (keyword: KeywordPath) => handleAddKeywords([keyword]);

  const handleAcceptSuggestion = async (keyword: KeywordPath, targets: Array<string>) => {
    if (targets.length === paths.length) return handleAddKeyword(keyword);
    const changed = await onKeywordsChanged(targets, { add: [keyword] });
    if (changed) rememberKeyword(keyword);
    return changed;
  };

  const handleRemoveKeyword = async (keyword: KeywordPath) => {
    if (await onKeywordsChanged(paths, { remove: [keyword] })) {
      setKeywords((current) => current.filter((path) => keywordKey(path) !== keywordKey(keyword)));
    }
  };

  const keywordSet = activeKeywordSet();
  const slotKeywords = keywordSet.keywords
    .map((keyword, index) => ({ keyword, slot: index + 1 }))
    .filter(({ keyword }) => keyword.length > 0);

  return (
    <div
      className="bg-surface/95 p-2 w-64 text-text-primary rounded-lg"
      onClick={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <div className="mb-2">
        <div className="flex flex-wrap gap-1 p-1 bg-surface rounded-md min-h-[32px] items-center">
          <AnimatePresence>
            {keywords.length > 0 ? (
              keywords.map((keyword) => (
                <motion.div
                  key={keywordKey(keyword)}
                  layout
                  variants={tagVariants}
                  initial={false}
                  animate="visible"
                  exit="exit"
                  className="min-w-0"
                >
                  <Chip
                    tooltip={keywordLabel(keyword)}
                    removeLabel={t('library.keywording.remove', { keyword: keywordLabel(keyword) })}
                    onRemove={() => void handleRemoveKeyword(keyword)}
                  >
                    {keywordLeaf(keyword)}
                  </Chip>
                </motion.div>
              ))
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

      {slotKeywords.length > 0 && (
        <div className="mb-1">
          <p className="text-xs font-semibold text-text-primary px-1 py-1 truncate">
            {keywordSet.name || t('library.keywording.setName', { number: activeKeywordSetIndex() + 1 })}
          </p>
          <div className="flex flex-col">
            {slotKeywords.map(({ keyword, slot }) => (
              <button
                key={keywordKey(keyword)}
                onClick={() => handleAddKeyword(keyword)}
                className="flex items-center justify-between gap-2 px-1 py-1 rounded-sm text-xs font-medium text-text-secondary hover:bg-card-active hover:text-text-primary"
                data-tooltip={keywordLabel(keyword)}
              >
                <span className="truncate">{keywordLeaf(keyword)}</span>
                {slot <= SET_SLOTS && <Shortcut keys={shortcutFor(`keyword_set_${slot}`)['data-shortcut']} />}
              </button>
            ))}
          </div>
        </div>
      )}

      <div className="h-px bg-text-secondary/20 my-1 mx-2" />
      {canSuggest && (
        <ActionRow
          icon={isSuggesting ? Loader2 : Sparkles}
          iconClassName={isSuggesting ? 'animate-spin' : undefined}
          label={t('library.keywording.suggest')}
          disabled={isSuggesting}
          onClick={() => void suggestKeywords(paths, 'menu')}
        />
      )}
      <ActionRow
        icon={Eraser}
        label={t('library.keywording.removeAi')}
        disabled={!hasAiKeywords}
        onClick={() => {
          hideContextMenu();
          void removeAiKeywords(paths);
        }}
      />
    </div>
  );
}
