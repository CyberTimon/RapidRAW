import { useMemo } from 'react';
import { BookmarkPlus, Check, FlagOff, PencilOff, Star, Tags, Video, VideoOff } from 'lucide-react';
import clsx from 'clsx';
import { useShallow } from 'zustand/react/shallow';
import { useTranslation } from 'react-i18next';
import { ImageFlag, RATING_OPERATORS, RatingOperator } from '../../types/library';
import { FLAG_ICONS } from '../../utils/imageFlags';
import { COLOR_LABELS } from '../../utils/adjustments';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import { openSmartAlbumEditor } from '../../store/useOrganizeStore';
import { currentViewRule } from '../../hooks/useSortedLibrary';
import { compilePills, samePill } from '../../utils/libraryFilter';
import { RuleOp, conditionQuery, newCondition } from '../../utils/smartRules';

export const ALL_COLORS = [...COLOR_LABELS, { name: 'none', color: '#9ca3af' }];

const RATING_OPS: Record<RatingOperator, RuleOp> = { gte: 'atLeast', lte: 'atMost', eq: 'is' };
const OPERATOR_OF: Partial<Record<RuleOp, RatingOperator>> = { atLeast: 'gte', atMost: 'lte', is: 'eq' };

const ratingPill = (rating: number, operator: RatingOperator) =>
  conditionQuery({ ...newCondition('rating'), op: RATING_OPS[operator], value: String(rating) });

const findRating = (tags: Array<string>) => {
  const { infos } = compilePills(tags);
  for (let index = 0; index < infos.length; index++) {
    const { editable, conditions } = infos[index];
    const condition = editable ? conditions[0] : null;
    const operator = condition?.field === 'rating' ? OPERATOR_OF[condition.op] : undefined;
    const value = Number(condition?.value);
    if (operator && Number.isInteger(value) && value >= 1 && value <= 5) return { index, value, operator };
  }
  return null;
};

const UNRATED_PILL = 'rating:0';

export function useFilterPills() {
  const { tags, storedOperator, setSearchCriteria, setLibrary } = useLibraryStore(
    useShallow((state) => ({
      tags: state.searchCriteria.tags,
      storedOperator: state.ratingOperator,
      setSearchCriteria: state.setSearchCriteria,
      setLibrary: state.setLibrary,
    })),
  );
  const rating = useMemo(() => findRating(tags), [tags]);
  const operator = rating?.operator ?? storedOperator;

  const setTags = (update: (all: Array<string>) => Array<string>) =>
    setSearchCriteria((prev) => ({ ...prev, tags: update(prev.tags) }));

  const isOn = (pill: string) => tags.some((tag) => samePill(tag, pill));

  const choose = (choices: Array<string>, picked: Array<string>) =>
    setTags((all) => [...all.filter((tag) => !choices.some((choice) => samePill(tag, choice))), ...picked]);

  const toggle = (pill: string, replaces: Array<string> = []) => choose([pill, ...replaces], isOn(pill) ? [] : [pill]);

  const setRating = (value: number | null, nextOperator: RatingOperator) =>
    setTags((all) => {
      const { infos } = compilePills(all);
      const isRating = (index: number) => infos[index].editable && infos[index].conditions[0].field === 'rating';
      const first = all.findIndex((_, index) => isRating(index));
      const next = value === null ? [] : [value < 0 ? UNRATED_PILL : ratingPill(value, nextOperator)];
      if (first < 0) return [...all, ...next];
      return all.flatMap((tag, index) => (index === first ? next : isRating(index) ? [] : [tag]));
    });

  const setOperator = (next: RatingOperator) => {
    setLibrary({ ratingOperator: next });
    if (rating) setRating(rating.value, next);
  };

  const ratingValue = rating ? rating.value : isOn(UNRATED_PILL) ? -1 : 0;

  return { tags, rating, ratingValue, operator, isOn, toggle, choose, setRating, setOperator };
}

export function useQuickFilterToggle(key: 'quickFilter' | 'dockedQuickFilter') {
  const isExpanded = useUIStore((s) => Boolean(s.uiVisibility[key]));
  const setUI = useUIStore((s) => s.setUI);
  const toggle = () => setUI((s) => ({ uiVisibility: { ...s.uiVisibility, [key]: !s.uiVisibility[key] } }));
  return { isExpanded, toggle };
}

export function QuickFilterControls({ className, canSave = false }: { className: string; canSave?: boolean }) {
  const { t } = useTranslation();
  const isFiltered = useLibraryStore(
    (state) => state.searchCriteria.tags.length > 0 || !!state.searchCriteria.text.trim(),
  );
  const { rating, operator, isOn, toggle, setRating, setOperator } = useFilterPills();
  const ratingOp = RATING_OPERATORS[operator];
  const PickIcon = FLAG_ICONS[ImageFlag.Pick];
  const RejectIcon = FLAG_ICONS[ImageFlag.Reject];

  const cycleOperator = () => setOperator(ratingOp.next);

  const flags = [
    { pill: 'flag:pick', icon: PickIcon, filled: true, label: t('library.filters.flag.picked') },
    { pill: 'flag:none', icon: FlagOff, filled: false, label: t('contextMenus.editor.unflagged') },
    { pill: 'flag:reject', icon: RejectIcon, filled: false, label: t('library.filters.flag.rejected') },
  ];

  const quickToggles = [
    { pill: 'edited:no', replaces: ['edited:yes'], icon: PencilOff, label: t('library.smartAlbum.quick.unedited') },
    { pill: 'kw:none', replaces: [], icon: Tags, label: t('library.smartAlbum.quick.noKeywords') },
    {
      pill: '-type:video -type:project',
      replaces: ['type:video', 'type:project'],
      icon: VideoOff,
      label: t('library.filters.hideVideos'),
    },
    {
      pill: 'type:video',
      replaces: ['-type:video -type:project'],
      icon: Video,
      label: t('library.filters.videosOnly'),
    },
  ];

  const iconClass = (active: boolean, filled = false) =>
    clsx(
      'transition-colors duration-150',
      active ? clsx('text-accent', filled && 'fill-accent') : 'text-text-secondary hover:text-accent',
    );

  return (
    <div className={className}>
      <div className="flex items-center gap-0.5">
        {[1, 2, 3, 4, 5].map((starValue) => (
          <button
            key={`qf-star-${starValue}`}
            data-tooltip={`${starValue} ${t(ratingOp.suffixKey)}`}
            onClick={() => setRating(rating?.value === starValue ? null : starValue, operator)}
            className="p-0.5 focus:outline-none"
          >
            <Star size={16} className={iconClass(!!rating && starValue <= rating.value, true)} />
          </button>
        ))}
        <button
          onClick={cycleOperator}
          data-tooltip={t(ratingOp.labelKey)}
          className="ml-1 w-5 h-5 flex items-center justify-center rounded text-sm font-semibold text-text-secondary hover:text-text-primary focus:outline-none"
        >
          {ratingOp.symbol}
        </button>
      </div>

      <div className="h-4 w-px bg-border-color"></div>

      <div className="flex items-center gap-1.5">
        {flags.map(({ pill, icon: Icon, filled, label }) => (
          <button
            key={pill}
            className="focus:outline-none transition-transform active:scale-95 hover:scale-110"
            onClick={() => toggle(pill, ['-flag:reject'])}
            aria-pressed={isOn(pill)}
            data-tooltip={label}
          >
            <Icon size={16} className={iconClass(isOn(pill), filled)} />
          </button>
        ))}
      </div>

      <div className="h-4 w-px bg-border-color"></div>

      <div className="flex items-center gap-1.5">
        {ALL_COLORS.map((color) => {
          const pill = `label:${color.name}`;
          const isSelected = isOn(pill);
          return (
            <button
              key={`qf-color-${color.name}`}
              onClick={() => toggle(pill)}
              className={clsx(
                'w-4 h-4 rounded-full transition-transform hover:scale-105 flex items-center justify-center focus:outline-none',
                isSelected ? 'ring-2 ring-accent ring-offset-1 ring-offset-bg-primary' : '',
              )}
              style={{ backgroundColor: color.color }}
              data-tooltip={
                color.name === 'none'
                  ? t('library.header.viewOptions.noLabel')
                  : t(`contextMenus.colors.${color.name}`, {
                      defaultValue: color.name.charAt(0).toUpperCase() + color.name.slice(1),
                    })
              }
            >
              {isSelected && <Check size={10} className="text-white drop-shadow-md" />}
            </button>
          );
        })}
      </div>

      <div className="h-4 w-px bg-border-color"></div>

      <div className="flex items-center gap-1.5">
        <button
          className="focus:outline-none transition-transform active:scale-95 hover:scale-110"
          onClick={() => toggle('type:raw', ['-type:raw'])}
          aria-pressed={isOn('type:raw')}
          data-tooltip={t('library.filters.raw.rawOnly')}
        >
          <span className={clsx('text-[10px] font-bold leading-none tracking-wide', iconClass(isOn('type:raw')))}>
            {t('library.smartAlbum.values.raw')}
          </span>
        </button>
        {quickToggles.map(({ pill, replaces, icon: Icon, label }) => (
          <button
            key={pill}
            className="focus:outline-none transition-transform active:scale-95 hover:scale-110"
            onClick={() => toggle(pill, replaces)}
            aria-pressed={isOn(pill)}
            data-tooltip={label}
          >
            <Icon size={16} className={iconClass(isOn(pill))} />
          </button>
        ))}
        {canSave && isFiltered && (
          <button
            className="focus:outline-none transition-transform active:scale-95 hover:scale-110 text-text-secondary hover:text-accent"
            onClick={() => openSmartAlbumEditor({ rule: currentViewRule() })}
            data-tooltip={t('library.smartAlbum.save')}
          >
            <BookmarkPlus size={16} />
          </button>
        )}
      </div>
    </div>
  );
}
