import { useState, useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { X, Plus } from 'lucide-react';
import { motion, AnimatePresence, Variants } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import { Invokes } from '../../../types/invokes';
import Text from '../../ui/Text';
import { TextVariants } from '../../../types/typography';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { expandGroupedPaths } from '../../../utils/imageGrouping';
import { keywordAddNeeded, reportFailedTagWrites, type TagChange } from '../../../utils/tagChange';
import i18n from 'i18next';
import { toast } from 'react-toastify';

interface TaggingSubMenuProps {
  paths: string[];
  initialTags: { tag: string; isUser: boolean }[];
  onTagsChanged: (paths: string[], change: TagChange, failedPaths?: string[]) => void;
  appSettings: any;
  hideContextMenu: () => void;
}

const USER_TAG_PREFIX = 'user:';

const tagVariants: Variants = {
  visible: { opacity: 1, scale: 1, transition: { type: 'spring', stiffness: 500, damping: 30 } },
  exit: { opacity: 0, scale: 0.8, transition: { duration: 0.15 } },
};

export default function TaggingSubMenu({
  paths,
  initialTags,
  onTagsChanged,
  appSettings,
  hideContextMenu,
}: TaggingSubMenuProps) {
  const { t } = useTranslation();
  const [tags, setTags] = useState<{ tag: string; isUser: boolean }[]>(initialTags);
  const [inputValue, setInputValue] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setTags(initialTags);
  }, [initialTags]);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  const getPathsToUpdate = () =>
    expandGroupedPaths(useLibraryStore.getState().imageList, paths, appSettings?.grouping ?? 'off');

  const handleAddTag = async (tagToAdd: string) => {
    const newTagValue = tagToAdd.trim().toLowerCase();
    const pathsToUpdate = getPathsToUpdate();
    if (newTagValue && keywordAddNeeded(pathsToUpdate, tags, newTagValue)) {
      try {
        const prefixedTag = `${USER_TAG_PREFIX}${newTagValue}`;
        const result = await invoke(Invokes.AddTagForPaths, { paths: pathsToUpdate, tag: prefixedTag });
        const failed = reportFailedTagWrites(result, pathsToUpdate.length);
        if (failed.length < pathsToUpdate.length) {
          const newTags = tags.some((t) => t.tag === newTagValue)
            ? tags
            : [...tags, { tag: newTagValue, isUser: true }].sort((a, b) => a.tag.localeCompare(b.tag));
          setTags(newTags);
        }
        onTagsChanged(paths, { add: prefixedTag }, failed);
        setInputValue('');
      } catch (err) {
        console.error(`Failed to add tag: ${err}`);
        toast.error(i18n.t('menus.tagging.addFailed', { error: String(err) }));
      }
    }
  };

  const handleRemoveTag = async (tagToRemove: { tag: string; isUser: boolean }) => {
    try {
      const prefixedTag = tagToRemove.isUser ? `${USER_TAG_PREFIX}${tagToRemove.tag}` : tagToRemove.tag;
      const pathsToUpdate = getPathsToUpdate();
      const result = await invoke(Invokes.RemoveTagForPaths, { paths: pathsToUpdate, tag: prefixedTag });
      const failed = reportFailedTagWrites(result, pathsToUpdate.length);
      if (failed.length < pathsToUpdate.length) setTags(tags.filter((t) => t.tag !== tagToRemove.tag));
      onTagsChanged(paths, { remove: prefixedTag }, failed);
    } catch (err) {
      console.error(`Failed to remove tag: ${err}`);
      toast.error(i18n.t('menus.tagging.removeFailed', { error: String(err) }));
    }
  };

  const handleInputKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      handleAddTag(inputValue);
    }
    if (e.key === 'Escape') {
      hideContextMenu();
    }
  };

  const shortcuts = appSettings?.taggingShortcuts || [];

  return (
    <div
      className="bg-surface/95 p-2 w-64 text-text-primary rounded-lg"
      onClick={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <div className="mb-2">
        <div className="flex flex-wrap gap-1 p-1 bg-surface rounded-md min-h-[32px] items-center">
          <AnimatePresence>
            {tags.length > 0 ? (
              tags.map((tagItem) => (
                <motion.div
                  key={tagItem.tag}
                  layout
                  variants={tagVariants}
                  initial={false}
                  animate="visible"
                  exit="exit"
                  onClick={() => handleRemoveTag(tagItem)}
                  data-tooltip={t('menus.tagging.removeTooltip', { tag: tagItem.tag })}
                  className="flex items-center gap-1 max-w-full bg-bg-primary text-text-primary text-xs font-medium px-2 py-1 rounded-sm group cursor-pointer"
                >
                  <span className="min-w-0 break-all">{tagItem.tag}</span>
                  <span className="shrink-0 rounded-full group-hover:bg-black/20 p-0.5 transition-colors">
                    <X size={12} />
                  </span>
                </motion.div>
              ))
            ) : (
              <motion.span
                key="no-tags-placeholder"
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
                transition={{ duration: 0.2 }}
                className="p-1 select-none"
              >
                <Text variant={TextVariants.small} className="italic">
                  {t('menus.tagging.noTags')}
                </Text>
              </motion.span>
            )}
          </AnimatePresence>
        </div>
      </div>

      <div className="relative mb-2">
        <input
          ref={inputRef}
          type="text"
          value={inputValue}
          onChange={(e) => setInputValue(e.target.value)}
          onKeyDown={handleInputKeyDown}
          placeholder={t('menus.tagging.placeholder')}
          className="w-full bg-surface border border-border-color rounded-md pl-2 pr-8 py-1.5 text-sm focus:outline-hidden"
        />
        <button
          onClick={() => handleAddTag(inputValue)}
          className="absolute right-1 top-1/2 -translate-y-1/2 p-1 rounded-full text-text-secondary hover:text-text-primary hover:bg-surface"
          data-tooltip={t('menus.tagging.addTagTooltip')}
        >
          <Plus size={16} />
        </button>
      </div>

      {shortcuts.length > 0 && (
        <div>
          <p className="text-xs font-semibold text-text-primary px-1 py-1">{t('menus.tagging.shortcutsHeading')}</p>
          <div className="flex flex-wrap gap-1">
            {shortcuts.map((shortcut: string) => (
              <button
                key={shortcut}
                onClick={() => handleAddTag(shortcut)}
                className="bg-surface text-text-secondary hover:bg-card-active hover:text-text-primary text-xs font-medium px-2 py-1 rounded-sm"
              >
                {shortcut}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
