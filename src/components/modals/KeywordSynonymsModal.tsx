import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { X } from 'lucide-react';
import Button from '../ui/Button';
import Input from '../ui/Input';
import { KeywordNode } from '../../types/organize';
import { setKeywordSynonyms } from '../../utils/libraryOps';
import LibraryModalFrame from './LibraryModalFrame';

interface KeywordSynonymsModalProps {
  node: KeywordNode | null;
  onClose(): void;
}

const withSynonym = (list: Array<string>, synonym: string) => {
  const value = synonym.trim();
  if (!value || list.some((entry) => entry.toLocaleLowerCase() === value.toLocaleLowerCase())) return list;
  return [...list, value];
};

export default function KeywordSynonymsModal({ node, onClose }: KeywordSynonymsModalProps) {
  const { t } = useTranslation();
  const [synonyms, setSynonyms] = useState<Array<string>>([]);
  const [draft, setDraft] = useState('');

  useEffect(() => {
    if (!node) return;
    setSynonyms(node.synonyms);
    setDraft('');
  }, [node]);

  const save = () => {
    const next = withSynonym(synonyms, draft);
    const isSame =
      next.length === node?.synonyms.length && next.every((entry, index) => entry === node.synonyms[index]);
    if (node && !isSame) void setKeywordSynonyms(node, next);
    onClose();
  };

  return (
    <LibraryModalFrame
      isOpen={!!node}
      onClose={onClose}
      title={t('library.navigator.modals.editSynonyms', { name: node?.name ?? '' })}
      footer={
        <>
          <Button
            className="bg-bg-primary shadow-transparent hover:bg-bg-primary text-white shadow-none"
            onClick={onClose}
            variant="ghost"
          >
            {t('library.keywording.sets.cancel')}
          </Button>
          <Button onClick={save}>{t('library.keywording.sets.save')}</Button>
        </>
      }
    >
      <div className="space-y-3">
        {synonyms.length > 0 && (
          <div className="flex flex-wrap gap-1.5">
            {synonyms.map((synonym) => (
              <div
                key={synonym}
                className="flex items-center gap-1 px-2 py-1 rounded-md bg-bg-primary text-xs text-text-primary max-w-full"
              >
                <span className="truncate">{synonym}</span>
                <button
                  onClick={() => setSynonyms((list) => list.filter((entry) => entry !== synonym))}
                  className="text-text-secondary hover:text-text-primary shrink-0"
                  data-tooltip={t('library.keywording.remove', { keyword: synonym })}
                  aria-label={t('library.keywording.remove', { keyword: synonym })}
                >
                  <X size={12} />
                </button>
              </div>
            ))}
          </div>
        )}
        <Input
          autoFocus
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (e.key !== 'Enter') return;
            e.preventDefault();
            setSynonyms((list) => withSynonym(list, draft));
            setDraft('');
          }}
          placeholder={t('library.navigator.modals.synonymPlaceholder')}
          bgClassName="bg-bg-primary"
        />
      </div>
    </LibraryModalFrame>
  );
}
