import { memo, useCallback, useEffect, useMemo, type MouseEvent } from 'react';
import { useTranslation } from 'react-i18next';
import type { ParseKeys, TFunction } from 'i18next';
import { Ban, Check, CopyCheck, Search, Star } from 'lucide-react';
import clsx from 'clsx';
import Button from '../../ui/Button';
import Text from '../../ui/Text';
import { TextColors, TextVariants } from '../../../types/typography';
import { PhotoGroup, PhotoGroupReason, ReviewKind } from '../../../types/organize';
import { ImageFile, ImageFlag, LibrarySection } from '../../../types/library';
import { LibraryDisplayMode, THUMBNAIL_SIZE_STEPS } from '../../../types/settings';
import { useLibraryStore } from '../../../store/useLibraryStore';
import {
  pendingRatings,
  pendingRejects,
  rateSuggested,
  rejectSuggested,
  shownGroups,
  useReviewStore,
} from '../../../store/useReviewStore';
import { useUIStore } from '../../../store/useUIStore';
import { libraryName } from '../../../store/videoIntegration';
import { findImage } from '../../../utils/imageFlags';
import { baseName, parentFolder, setPhotoFlags } from '../../../utils/libraryOps';
import { clearLibrarySelection } from '../../../hooks/useLibraryActions';
import type { MainLibraryProps } from '../MainLibrary';
import LibraryGrid from './LibraryGrid';

const ACTIONS_HEIGHT = 56;
const MIN_LABELED_WIDTH = 160;

const REASON_LABELS: Record<PhotoGroupReason, ParseKeys> = {
  fingerprint: 'library.review.reasons.fingerprint',
  capture: 'library.review.reasons.capture',
  similar: 'library.review.reasons.similar',
  blurry: 'library.review.reasons.blurry',
  closedEyes: 'library.review.reasons.closedEyes',
};

const EMPTY_LABELS: Record<ReviewKind, ParseKeys> = {
  duplicates: 'library.duplicates.allResolved',
  culling: 'library.review.allReviewed',
};

interface PhotoGroupsViewProps extends MainLibraryProps {
  kind: ReviewKind;
  isFiltered: boolean;
  selectionModeActive: boolean;
}

interface ReviewSection extends LibrarySection {
  group: PhotoGroup;
  isIndependent: boolean;
}

const keepPhoto = (image: ImageFile, members: ImageFile[], label: string) => {
  const isKept = image.flag === ImageFlag.Pick;
  return setPhotoFlags(
    members
      .filter((member) => !isKept || member.path === image.path || member.flag === ImageFlag.Reject)
      .map((member) => ({
        path: member.path,
        flag: isKept ? null : member.path === image.path ? ImageFlag.Pick : ImageFlag.Reject,
      })),
    label,
  );
};

const rejectPhoto = (image: ImageFile, label: string) =>
  setPhotoFlags([{ path: image.path, flag: image.flag === ImageFlag.Reject ? null : ImageFlag.Reject }], label);

const scoreLabel = (reason: PhotoGroupReason, score: number | undefined, t: TFunction) => {
  if (score === undefined) return null;
  if (reason === 'similar') return t('library.review.score', { score });
  if (reason === 'blurry') return t('library.review.sharpness', { sharpness: score });
  return null;
};

const ReviewActions = memo(function ReviewActions({
  image,
  section,
  reasons,
  showLabels,
  onContextMenu,
}: {
  image: ImageFile;
  section: ReviewSection;
  reasons: PhotoGroup[];
  showLabels: boolean;
  onContextMenu(event: MouseEvent, path: string): void;
}) {
  const { t } = useTranslation();
  const { group, isIndependent } = section;
  const sourcePath = image.path.split('?vc=')[0];
  const name = libraryName(sourcePath);
  const isKept = image.flag === ImageFlag.Pick;
  const isRejected = image.flag === ImageFlag.Reject;
  const keepLabel = t('library.duplicates.keep');
  const rejectLabel = t('library.duplicates.reject');
  const details = reasons
    .map(
      (reason) =>
        scoreLabel(reason.reason, reason.scores?.[image.path], t) ??
        (reason === group ? null : t(REASON_LABELS[reason.reason])),
    )
    .filter(Boolean);

  return (
    <div
      className="flex flex-col gap-1.5 pt-1.5"
      style={{ height: ACTIONS_HEIGHT }}
      onClick={(event) => event.stopPropagation()}
      onContextMenu={(event) => onContextMenu(event, image.path)}
    >
      <Text variant={TextVariants.small} className="truncate" data-tooltip={image.path}>
        {details.join(' · ') || baseName(parentFolder(sourcePath))}
      </Text>
      <div className="flex gap-1">
        <Button
          className={clsx(
            'flex-1 min-w-0 h-7 py-0! px-2! gap-1! text-xs! font-medium! transition-colors',
            isKept ? 'bg-accent' : 'bg-surface text-text-secondary! hover:text-text-primary!',
          )}
          onClick={() =>
            void keepPhoto(
              image,
              isIndependent ? [image] : section.images,
              t('library.duplicates.actions.keep', { name }),
            )
          }
          data-tooltip={isIndependent ? (showLabels ? undefined : keepLabel) : t('library.duplicates.keepTooltip')}
          aria-label={keepLabel}
          aria-pressed={isKept}
        >
          <Check size={13} className="shrink-0" />
          {showLabels && <span className="truncate">{keepLabel}</span>}
        </Button>
        <Button
          className={clsx(
            'flex-1 min-w-0 h-7 py-0! px-2! gap-1! text-xs! font-medium! transition-colors',
            isRejected ? 'bg-red-500/80! text-white!' : 'bg-surface text-text-secondary! hover:text-text-primary!',
          )}
          onClick={() => void rejectPhoto(image, t('library.duplicates.actions.reject', { name }))}
          data-tooltip={showLabels ? undefined : rejectLabel}
          aria-label={rejectLabel}
          aria-pressed={isRejected}
        >
          <Ban size={13} className="shrink-0" />
          {showLabels && <span className="truncate">{rejectLabel}</span>}
        </Button>
      </div>
    </div>
  );
});

export default function PhotoGroupsView({ kind, isFiltered, ...gridProps }: PhotoGroupsViewProps) {
  const { activePath, imageList, multiSelectedPaths, onContextMenu, onEmptyAreaContextMenu } = gridProps;
  const { t } = useTranslation();
  const groups = useReviewStore((state) => state.groups[kind]);
  const suggestedRejects = useReviewStore((state) => state.suggestedRejects);
  const suggestedRatings = useReviewStore((state) => state.suggestedRatings);
  const imageRatings = useLibraryStore((state) => state.imageRatings);
  const isLibraryShown = useUIStore((state) => state.activeView === 'library');
  const sections = useMemo<ReviewSection[]>(
    () =>
      shownGroups(groups, imageList).map(({ group, images, isIndependent }) => ({
        title: t(REASON_LABELS[group.reason]),
        images,
        bestPath: group.best,
        group,
        isIndependent,
      })),
    [groups, imageList, t],
  );
  const reasonsByPath = useMemo(() => {
    const reasons = new Map<string, PhotoGroup[]>();
    groups?.forEach((group) => group.paths.forEach((path) => reasons.set(path, [...(reasons.get(path) ?? []), group])));
    return reasons;
  }, [groups]);

  useEffect(() => {
    if (!isLibraryShown) return;
    const shownSelection = multiSelectedPaths.filter((path) => findImage(imageList, path));
    const isActiveHidden = !!activePath && !findImage(imageList, activePath);
    if (!isActiveHidden && shownSelection.length === multiSelectedPaths.length) return;
    if (shownSelection.length === 0) {
      clearLibrarySelection();
      return;
    }
    useLibraryStore.getState().setLibrary({ multiSelectedPaths: shownSelection });
    if (isActiveHidden) {
      const nextPath = shownSelection[shownSelection.length - 1];
      useLibraryStore.getState().setLibrary({ libraryActivePath: nextPath });
      useUIStore.getState().imageSelectHandler?.(nextPath, false);
    }
  }, [isLibraryShown, imageList, multiSelectedPaths, activePath]);

  const pending = useMemo(
    () => (kind === 'culling' ? pendingRejects(suggestedRejects, imageList).length : 0),
    [kind, suggestedRejects, imageList],
  );
  const unrated = useMemo(
    () => (kind === 'culling' ? pendingRatings(suggestedRatings, imageList, imageRatings).length : 0),
    [kind, suggestedRatings, imageList, imageRatings],
  );
  const photoCount = sections.reduce((sum, section) => sum + section.images.length, 0);
  const renderItemActions = useCallback(
    (image: ImageFile, section: ReviewSection, width: number) => (
      <ReviewActions
        image={image}
        section={section}
        reasons={reasonsByPath.get(image.path)!}
        showLabels={width >= MIN_LABELED_WIDTH}
        onContextMenu={onContextMenu}
      />
    ),
    [onContextMenu, reasonsByPath],
  );

  if (sections.length === 0) {
    const Icon = isFiltered ? Search : CopyCheck;
    return (
      <div className="flex-1 flex flex-col items-center justify-center gap-3" onContextMenu={onEmptyAreaContextMenu}>
        <Icon className="h-12 w-12 text-text-secondary" />
        <Text>{t(isFiltered ? 'library.search.noResults' : EMPTY_LABELS[kind])}</Text>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 flex flex-col">
      <div className="px-2 pt-3 shrink-0 flex items-center justify-between gap-3 min-h-7">
        <Text variant={TextVariants.small} color={TextColors.secondary}>
          {t('library.duplicates.groups', { count: sections.length })} ·{' '}
          {t('library.duplicates.photos', { count: photoCount })}
        </Text>
        <div className="flex items-center gap-2">
          {unrated > 0 && (
            <Button
              className="h-7 py-0! px-3! gap-1.5! text-xs! font-medium!"
              onClick={() => void rateSuggested(imageList)}
              data-tooltip={t('library.review.rateSuggestedTooltip')}
            >
              <Star size={13} />
              {t('library.review.rateSuggested', { count: unrated })}
            </Button>
          )}
          {pending > 0 && (
            <Button
              className="h-7 py-0! px-3! gap-1.5! text-xs! font-medium!"
              onClick={() => void rejectSuggested(imageList)}
            >
              <Ban size={13} />
              {t('library.review.rejectSuggested', { count: pending })}
            </Button>
          )}
        </div>
      </div>
      <LibraryGrid
        {...gridProps}
        libraryDisplayMode={LibraryDisplayMode.Grid}
        thumbnailSizeOptions={THUMBNAIL_SIZE_STEPS}
        sections={sections}
        renderItemActions={renderItemActions}
        itemActionsHeight={ACTIONS_HEIGHT}
      />
    </div>
  );
}
