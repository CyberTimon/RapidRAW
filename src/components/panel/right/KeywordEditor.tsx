import { useEffect, useMemo, useRef } from 'react';
import { useTranslation } from 'react-i18next';
import { AnimatePresence, motion } from 'framer-motion';
import clsx from 'clsx';
import { Check, Eraser, Filter, Loader2, MoreHorizontal, Paintbrush, Sparkles, Tags, Trash2, X } from 'lucide-react';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { OPTION_SEPARATOR, Option } from '../../../types/ui';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useUIStore } from '../../../store/useUIStore';
import { keywordChip, showLibraryPhotos } from '../../../store/useNavigatorStore';
import {
  activeKeywordSet,
  addToKeywordSet,
  openKeywordSets,
  rememberKeyword,
  removeAiKeywords,
  setPainter,
  toggleKeyword,
  useOrganizeStore,
} from '../../../store/useOrganizeStore';
import { useLibraryActions } from '../../../hooks/useLibraryActions';
import { useShortcuts } from '../../../hooks/useShortcuts';
import {
  KeywordPath,
  hasKeyword,
  impliedKeywords,
  keywordKey,
  keywordLabel,
  keywordLeaf,
  keywordUsage,
} from '../../../utils/keywords';
import KeywordField, { KeywordFieldHandle } from '../library/KeywordField';
import KeywordSuggestionChips from '../library/KeywordSuggestionChips';
import {
  AUTO_SUGGEST_LIMIT,
  cancelSuggestions,
  hasSuggestionsFor,
  suggestKeywords,
  useKeywordSuggestions,
} from '../../../store/useKeywordSuggestions';

const SUGGESTION_DELAY_MS = 250;

const chipClass =
  'flex items-center gap-1 px-2 py-1 rounded-md border transition-colors text-xs font-medium max-w-full';

const KEYWORD_SET_SHORTCUTS = 9;

const isTextEntry = (target: EventTarget | null) =>
  target instanceof HTMLElement && !!target.closest('input, textarea, [contenteditable="true"]');

export default function KeywordEditor({ targetPaths }: { targetPaths: Array<string> }) {
  const { t } = useTranslation();
  const { showContextMenu, showMenuAt, menuState } = useContextMenu();
  const isMenuOpen: boolean = menuState.isVisible;
  const shortcuts = useShortcuts();
  const { handleKeywordsChanged } = useLibraryActions();
  const imageList = useLibraryStore((state) => state.imageList);
  const painter = useOrganizeStore((state) => state.painter);
  const recentKeywords = useOrganizeStore((state) => state.recentKeywords);
  const aiEnabled = useSettingsStore((state) => state.appSettings?.enableAiTagging ?? false);
  const keywordSets = useSettingsStore((state) => state.appSettings?.keywordSets);
  const activeSetIndex = useSettingsStore((state) => state.appSettings?.activeKeywordSet ?? 0);
  const activeView = useUIStore((state) => state.activeView);
  const fieldRef = useRef<KeywordFieldHandle>(null);
  const targetKey = targetPaths.join('\n');
  const { isLoading: isSuggesting } = useKeywordSuggestions(targetPaths);

  const images = useMemo(() => {
    const targets = new Set(targetPaths);
    return imageList.filter((image) => targets.has(image.path));
  }, [imageList, targetPaths]);

  const usage = useMemo(() => keywordUsage(images), [images]);
  const total = images.length;
  const fullKeywords = useMemo(
    () => usage.filter((entry) => entry.count === total).map((entry) => entry.path),
    [usage, total],
  );
  const implied = useMemo(() => impliedKeywords(usage.map((entry) => entry.path)), [usage]);
  const hasAiKeywords = images.some((image) => (image.from_ai?.length ?? 0) > 0);
  const keywordSet = useMemo(() => activeKeywordSet(), [keywordSets, activeSetIndex]);

  useEffect(() => () => setPainter(null), [activeView]);

  useEffect(() => {
    if (!painter || isMenuOpen) return;
    const disarm = (event: KeyboardEvent) => {
      if (
        event.key !== 'Escape' ||
        useUIStore.getState().openModals > 0 ||
        isTextEntry(event.target) ||
        isTextEntry(document.activeElement)
      )
        return;
      event.preventDefault();
      event.stopPropagation();
      setPainter(null);
    };
    window.addEventListener('keydown', disarm, true);
    return () => window.removeEventListener('keydown', disarm, true);
  }, [painter, isMenuOpen]);

  useEffect(() => () => cancelSuggestions('panel'), [targetKey]);

  useEffect(() => {
    if (!aiEnabled || targetPaths.length === 0 || targetPaths.length > AUTO_SUGGEST_LIMIT) return;
    const timer = setTimeout(() => {
      if (!hasSuggestionsFor(targetPaths)) void suggestKeywords(targetPaths, 'panel', false);
    }, SUGGESTION_DELAY_MS);
    return () => clearTimeout(timer);
  }, [aiEnabled, targetKey]);

  const addKeywords = async (list: Array<KeywordPath>, paths = targetPaths) => {
    const missing = paths === targetPaths ? list.filter((path) => !hasKeyword(fullKeywords, path)) : list;
    if (missing.length === 0) return true;
    const changed = await handleKeywordsChanged(paths, { add: missing });
    if (changed) missing.forEach(rememberKeyword);
    return changed;
  };

  const addKeyword = async (path: KeywordPath, paths = targetPaths) =>
    path.length > 0 && (await addKeywords([path], paths));

  const removeKeyword = (path: KeywordPath) => handleKeywordsChanged(targetPaths, { remove: [path] });

  const togglePainter = () => {
    if (painter) {
      setPainter(null);
      return;
    }
    const typed = fieldRef.current?.text().trim() ? fieldRef.current.resolved() : null;
    const keyword = typed ?? recentKeywords[0] ?? fullKeywords[0] ?? null;
    if (keyword) setPainter(keyword);
  };

  const canPaint = !!painter || recentKeywords.length > 0 || fullKeywords.length > 0;

  const openChipMenu = (event: React.MouseEvent, path: KeywordPath) => {
    event.preventDefault();
    event.stopPropagation();
    const sets = keywordSets?.length ? keywordSets : [{ name: '', keywords: [] }];
    const options: Array<Option> = [
      {
        label: t('library.navigator.menu.showPhotos'),
        icon: Filter,
        onClick: () => showLibraryPhotos(keywordChip(path)),
      },
      {
        label: t('library.keywording.removeKeyword'),
        icon: Trash2,
        isDestructive: true,
        onClick: () => void removeKeyword(path),
      },
      { type: OPTION_SEPARATOR },
      { label: t('library.keywording.useAsPainter'), icon: Paintbrush, onClick: () => setPainter(path) },
      {
        label: t('library.keywording.addToSet'),
        icon: Tags,
        submenu: sets.map((set, index) => {
          const isInSet = hasKeyword(set.keywords, path);
          return {
            label: set.name || t('library.keywording.setName', { number: index + 1 }),
            icon: isInSet ? Check : undefined,
            disabled: isInSet,
            onClick: () => addToKeywordSet(index, path),
          };
        }),
      },
    ];
    showContextMenu(event.clientX, event.clientY, options);
  };

  const openMenu = (e: React.MouseEvent<HTMLButtonElement>) => {
    const sets = keywordSets ?? [];
    const options: Array<Option> = [
      {
        label: t('library.keywording.removeAi'),
        icon: Eraser,
        disabled: !hasAiKeywords,
        onClick: () => void removeAiKeywords(targetPaths),
      },
      { type: OPTION_SEPARATOR },
      {
        label: t('library.keywording.keywordSets'),
        icon: Tags,
        submenu: [
          ...sets.map((set, index) => ({
            label: set.name || t('library.keywording.setName', { number: index + 1 }),
            icon: index === Math.min(activeSetIndex, sets.length - 1) ? Check : undefined,
            onClick: () => {
              const { appSettings, handleSettingsChange } = useSettingsStore.getState();
              if (appSettings) void handleSettingsChange({ ...appSettings, activeKeywordSet: index });
            },
          })),
          ...(sets.length > 0 ? [{ type: OPTION_SEPARATOR }] : []),
          { label: t('library.keywording.editSets'), onClick: openKeywordSets },
        ],
      },
    ];
    showMenuAt(e.currentTarget.getBoundingClientRect(), options);
  };

  return (
    <div>
      <div className="flex items-center justify-between mb-2">
        <Text
          variant={TextVariants.small}
          color={TextColors.primary}
          weight={TextWeights.semibold}
          className="uppercase tracking-wider block"
        >
          {t('library.keywording.title')}
        </Text>
        <button
          onClick={openMenu}
          className="p-1 -mr-1 rounded-md text-text-secondary hover:text-text-primary hover:bg-card-active transition-colors"
          data-tooltip={t('library.keywording.menu')}
        >
          <MoreHorizontal size={14} />
        </button>
      </div>

      <div className="flex flex-wrap gap-1 mb-2">
        <AnimatePresence initial={false}>
          {usage.length === 0 && (
            <Text key="none" variant={TextVariants.small} className="italic text-text-secondary">
              {t('library.keywording.none')}
            </Text>
          )}
          {usage.map(({ path, count }) => {
            const partial = count < total;
            return (
              <motion.div
                key={keywordKey(path)}
                layout
                initial={{ opacity: 0, scale: 0.8 }}
                animate={{ opacity: 1, scale: 1 }}
                exit={{ opacity: 0, scale: 0.8 }}
                className={clsx(
                  chipClass,
                  'group bg-bg-primary',
                  partial
                    ? clsx(
                        'border-dashed border-text-tertiary/50 text-text-secondary',
                        'cursor-pointer hover:text-text-primary',
                      )
                    : 'border-surface text-text-primary',
                )}
                onClick={partial ? () => void addKeyword(path) : undefined}
                onContextMenu={(event) => openChipMenu(event, path)}
                data-tooltip={
                  partial
                    ? t('library.keywording.partialTooltip', { keyword: keywordLabel(path), fits: count, total })
                    : keywordLabel(path)
                }
              >
                <span className="truncate">{keywordLeaf(path)}</span>
                {partial && <span className="text-text-tertiary tabular-nums">{`${count}/${total}`}</span>}
                <button
                  onClick={(e) => {
                    e.stopPropagation();
                    void removeKeyword(path);
                  }}
                  className="opacity-50 group-hover:opacity-100 hover:text-text-primary"
                  data-tooltip={t('library.keywording.remove', { keyword: keywordLabel(path) })}
                >
                  <X size={10} />
                </button>
              </motion.div>
            );
          })}
          {implied.map((path) => (
            <motion.div
              key={`implied-${keywordKey(path)}`}
              layout
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              className={clsx(chipClass, 'border-transparent text-text-tertiary cursor-default')}
              data-tooltip={t('library.keywording.implied', { keyword: keywordLabel(path) })}
            >
              <span className="truncate">{keywordLeaf(path)}</span>
            </motion.div>
          ))}
        </AnimatePresence>
      </div>

      <div className="flex items-center gap-1.5">
        <KeywordField
          ref={fieldRef}
          onSubmit={(path) => addKeyword(path)}
          onSubmitList={(list) => addKeywords(list)}
          placeholder={t('library.keywording.placeholder')}
          className="flex-1 min-w-0 bg-bg-primary border border-surface focus-within:border-accent rounded-md px-2 py-1.5 transition-colors"
          addLabel={t('library.keywording.add')}
        />
        <button
          onMouseDown={(e) => e.preventDefault()}
          onClick={togglePainter}
          disabled={!canPaint}
          className={clsx(
            'p-1.5 rounded-md border transition-colors disabled:opacity-30',
            painter
              ? 'bg-accent/15 border-accent text-accent'
              : 'border-surface text-text-secondary hover:text-text-primary hover:bg-card-active',
          )}
          data-tooltip={
            painter
              ? t('library.keywording.painterArmed', { keyword: keywordLabel(painter) })
              : t('library.keywording.painter')
          }
        >
          <Paintbrush size={14} />
        </button>
        <button
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => void suggestKeywords(targetPaths, 'panel')}
          disabled={targetPaths.length === 0 || isSuggesting}
          className="p-1.5 rounded-md border border-surface text-text-secondary hover:text-text-primary hover:bg-card-active transition-colors disabled:opacity-30 disabled:hover:bg-transparent"
          data-tooltip={t('library.keywording.suggest')}
        >
          {isSuggesting ? <Loader2 size={14} className="animate-spin" /> : <Sparkles size={14} />}
        </button>
      </div>

      {painter && (
        <div className="mt-2 flex items-center gap-1.5">
          <div className={clsx(chipClass, 'bg-accent/15 border-accent/40 text-accent')}>
            <Paintbrush size={11} className="shrink-0" />
            <span className="truncate" data-tooltip={keywordLabel(painter)}>
              {keywordLeaf(painter)}
            </span>
            <button onClick={() => setPainter(null)} className="opacity-70 hover:opacity-100">
              <X size={10} />
            </button>
          </div>
        </div>
      )}

      <KeywordSuggestionChips className="mt-2" paths={targetPaths} existing={fullKeywords} onAccept={addKeyword} />

      {keywordSet.keywords.some((path) => path.length > 0) && (
        <div className="mt-2 flex flex-wrap gap-1">
          {keywordSet.keywords.map((path, index) =>
            path.length === 0 ? null : (
              <button
                key={`${index}-${keywordKey(path)}`}
                onClick={() => void toggleKeyword(path, targetPaths)}
                className={clsx(
                  'text-xs font-medium px-1.5 py-0.5 rounded-sm border transition-all',
                  hasKeyword(fullKeywords, path)
                    ? 'bg-card-active text-text-primary border-border-color'
                    : 'bg-bg-secondary text-text-secondary border-transparent hover:bg-card-active hover:border-border-color',
                )}
                data-tooltip={keywordLabel(path)}
                {...(index < KEYWORD_SET_SHORTCUTS ? shortcuts(`keyword_set_${index + 1}`) : {})}
              >
                {keywordLeaf(path)}
              </button>
            ),
          )}
        </div>
      )}
    </div>
  );
}
