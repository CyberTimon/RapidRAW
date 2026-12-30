import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { ImageSparkles, X } from 'lucide-react';
import Text from '../../ui/Text';
import { TextVariants } from '../../../types/typography';
import { KeywordSuggestion } from '../../../types/organize';
import { KeywordPath, hasKeyword, keywordKey, keywordLabel, keywordLeaf } from '../../../utils/keywords';
import { dismissSuggestion, dropSuggestion, useKeywordSuggestions } from '../../../store/useKeywordSuggestions';

interface KeywordSuggestionChipsProps {
  paths: Array<string>;
  existing: Array<KeywordPath>;
  onAccept(keyword: KeywordPath, paths: Array<string>): Promise<boolean>;
  className?: string;
}

export default function KeywordSuggestionChips({ paths, existing, onAccept, className }: KeywordSuggestionChipsProps) {
  const { t } = useTranslation();
  const { suggestions, isRequested, isEmpty } = useKeywordSuggestions(paths);
  if (isEmpty && isRequested) {
    return (
      <Text variant={TextVariants.small} className={clsx('italic', className)}>
        {t('library.keywording.noSuggestions')}
      </Text>
    );
  }
  const visible = (suggestions ?? []).filter((suggestion) => !hasKeyword(existing, suggestion.path));
  if (visible.length === 0) return null;

  const accept = async (suggestion: KeywordSuggestion) => {
    const targets = suggestion.paths?.length ? suggestion.paths : paths;
    if (await onAccept(suggestion.path, targets)) dropSuggestion(paths, suggestion.path);
  };

  return (
    <div className={clsx('flex flex-wrap gap-1', className)}>
      {visible.map((suggestion) => (
        <div
          key={keywordKey(suggestion.path)}
          className="group flex items-center gap-1 px-2 py-1 rounded-md border border-dashed border-accent/40 text-xs font-medium max-w-full text-text-secondary hover:text-text-primary hover:border-accent cursor-pointer transition-colors"
          onClick={() => void accept(suggestion)}
          data-tooltip={keywordLabel(suggestion.path)}
        >
          <ImageSparkles size={10} className="shrink-0 text-accent" />
          <span className="truncate">
            {suggestion.count < suggestion.total
              ? t('library.keywording.suggestionCount', {
                  keyword: keywordLeaf(suggestion.path),
                  fits: suggestion.count,
                  total: suggestion.total,
                })
              : keywordLeaf(suggestion.path)}
          </span>
          <button
            onClick={(event) => {
              event.stopPropagation();
              dismissSuggestion(paths, suggestion.path);
            }}
            className="opacity-50 group-hover:opacity-100"
            data-tooltip={t('library.keywording.dismiss')}
          >
            <X size={10} />
          </button>
        </div>
      ))}
    </div>
  );
}
