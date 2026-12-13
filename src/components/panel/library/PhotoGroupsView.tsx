import { memo, useEffect, useMemo, type MouseEvent } from 'react';
import { List, type RowComponentProps } from 'react-window';
import { useDraggable } from '@dnd-kit/core';
import { useTranslation } from 'react-i18next';
import type { ParseKeys, TFunction } from 'i18next';
import { Ban, Check, CopyCheck, Star } from 'lucide-react';
import clsx from 'clsx';
import Button from '../../ui/Button';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { PhotoGroup, PhotoGroupReason, ReviewKind } from '../../../types/organize';
import { ImageFile, ImageFlag } from '../../../types/library';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useProcessStore } from '../../../store/useProcessStore';
import { pendingRejects, rejectSuggested, useReviewStore } from '../../../store/useReviewStore';
import { libraryName } from '../../../store/videoIntegration';
import { useThumbnailRequestQueue } from '../../../hooks/useThumbnailRequestQueue';
import { findImage } from '../../../utils/imageFlags';
import { baseName, parentFolder, setPhotoFlags } from '../../../utils/libraryOps';

const ROW_HEIGHT = 222;

const REASON_LABELS: Record<PhotoGroupReason, ParseKeys> = {
  fingerprint: 'library.review.reasons.fingerprint',
  capture: 'library.review.reasons.capture',
  similar: 'library.review.reasons.similar',
  blurry: 'library.review.reasons.blurry',
  closedEyes: 'library.review.reasons.closedEyes',
};

const INDEPENDENT_REASONS = new Set<PhotoGroupReason>(['blurry', 'closedEyes']);

const EMPTY_LABELS: Record<ReviewKind, ParseKeys> = {
  duplicates: 'library.duplicates.allResolved',
  culling: 'library.review.allReviewed',
};

interface PhotoGroupsViewProps {
  kind: ReviewKind;
  imageList: ImageFile[];
  onContextMenu(event: MouseEvent, path: string): void;
  onImageClick(path: string, event: MouseEvent): void;
  onImageDoubleClick(path: string): void;
  onRequestThumbnails?(paths: string[]): void;
}

interface VisibleGroup {
  group: PhotoGroup;
  images: ImageFile[];
  isIndependent: boolean;
}

interface RowProps {
  groups: VisibleGroup[];
  selected: Set<string>;
  queueThumbnail(path: string): void;
  onContextMenu(event: MouseEvent, path: string): void;
  onImageClick(path: string, event: MouseEvent): void;
  onImageDoubleClick(path: string): void;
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

const PhotoTile = memo(function PhotoTile({
  image,
  visible,
  isSelected,
  queueThumbnail,
  onContextMenu,
  onImageClick,
  onImageDoubleClick,
}: {
  image: ImageFile;
  visible: VisibleGroup;
  isSelected: boolean;
  queueThumbnail(path: string): void;
  onContextMenu(event: MouseEvent, path: string): void;
  onImageClick(path: string, event: MouseEvent): void;
  onImageDoubleClick(path: string): void;
}) {
  const { t } = useTranslation();
  const thumbnail = useProcessStore((state) => state.thumbnails[image.path]);
  const { attributes, listeners, setNodeRef, isDragging } = useDraggable({
    id: `review-${image.path}`,
    data: { type: 'library-image', path: image.path },
  });
  const { group, isIndependent } = visible;
  const name = libraryName(image.path.split('?vc=')[0]);
  const detail =
    scoreLabel(group.reason, group.scores?.[image.path], t) ?? baseName(parentFolder(image.path.split('?vc=')[0]));
  const isKept = image.flag === ImageFlag.Pick;
  const isRejected = image.flag === ImageFlag.Reject;

  useEffect(() => {
    if (!thumbnail) queueThumbnail(image.path);
  }, [thumbnail, image.path, queueThumbnail]);

  return (
    <div className="w-40 shrink-0 flex flex-col gap-1.5" onClick={(event) => event.stopPropagation()}>
      <div
        ref={setNodeRef}
        {...listeners}
        {...attributes}
        className={clsx(
          'relative h-32 rounded-md overflow-hidden bg-surface cursor-pointer ring-2 transition-shadow',
          isSelected ? 'ring-accent' : 'ring-transparent',
          isDragging && 'opacity-50',
        )}
        onClick={(event) => {
          event.stopPropagation();
          onImageClick(image.path, event);
        }}
        onDoubleClick={() => onImageDoubleClick(image.path)}
        onContextMenu={(event) => onContextMenu(event, image.path)}
      >
        {thumbnail && (
          <img
            src={thumbnail}
            alt=""
            className={clsx('w-full h-full object-contain', isRejected && 'opacity-40')}
            draggable={false}
          />
        )}
        {group.best === image.path && (
          <Text
            as="span"
            variant={TextVariants.small}
            color={TextColors.white}
            className="absolute top-1.5 left-1.5 flex items-center gap-1 px-1.5 py-0.5 rounded bg-green-600/90"
          >
            <Star size={11} />
            {t('library.review.best')}
          </Text>
        )}
      </div>
      <div className="min-w-0">
        <Text variant={TextVariants.small} weight={TextWeights.medium} className="truncate" data-tooltip={image.path}>
          {name}
        </Text>
        <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
          {detail}
        </Text>
      </div>
      <div className="flex gap-1">
        <Button
          className={clsx(
            'flex-1 h-7 py-0! px-2! gap-1! text-xs! font-medium! transition-colors',
            isKept ? 'bg-accent' : 'bg-surface text-text-secondary! hover:text-text-primary!',
          )}
          onClick={() =>
            void keepPhoto(
              image,
              isIndependent ? [image] : visible.images,
              t('library.duplicates.actions.keep', { name }),
            )
          }
          data-tooltip={isIndependent ? undefined : t('library.duplicates.keepTooltip')}
          aria-pressed={isKept}
        >
          <Check size={13} />
          {t('library.duplicates.keep')}
        </Button>
        <Button
          className={clsx(
            'flex-1 h-7 py-0! px-2! gap-1! text-xs! font-medium! transition-colors',
            isRejected ? 'bg-red-500/80! text-white!' : 'bg-surface text-text-secondary! hover:text-text-primary!',
          )}
          onClick={() => void rejectPhoto(image, t('library.duplicates.actions.reject', { name }))}
          aria-pressed={isRejected}
        >
          <Ban size={13} />
          {t('library.duplicates.reject')}
        </Button>
      </div>
    </div>
  );
});

function GroupRow({
  index,
  style,
  groups,
  selected,
  queueThumbnail,
  onContextMenu,
  onImageClick,
  onImageDoubleClick,
}: RowComponentProps<RowProps>) {
  const { t } = useTranslation();
  const visible = groups[index];
  return (
    <div style={style} className="px-4 py-3">
      <div className="h-full flex flex-col gap-2 border-b border-surface pb-3">
        <Text variant={TextVariants.small} color={TextColors.secondary} weight={TextWeights.semibold}>
          {t(REASON_LABELS[visible.group.reason])} · {t('library.duplicates.photos', { count: visible.images.length })}
        </Text>
        <div className="flex gap-3 overflow-x-auto custom-scrollbar pb-1">
          {visible.images.map((image) => (
            <PhotoTile
              key={image.path}
              image={image}
              visible={visible}
              isSelected={selected.has(image.path)}
              queueThumbnail={queueThumbnail}
              onContextMenu={onContextMenu}
              onImageClick={onImageClick}
              onImageDoubleClick={onImageDoubleClick}
            />
          ))}
        </div>
      </div>
    </div>
  );
}

const visibleGroups = (groups: PhotoGroup[] | null, imageList: ImageFile[]): VisibleGroup[] =>
  (groups ?? [])
    .map((group) => ({
      group,
      images: group.paths.map((path) => findImage(imageList, path)).filter((image): image is ImageFile => !!image),
      isIndependent: INDEPENDENT_REASONS.has(group.reason),
    }))
    .filter(({ images, isIndependent }) => images.length > (isIndependent ? 0 : 1));

export default function PhotoGroupsView({
  kind,
  imageList,
  onContextMenu,
  onImageClick,
  onImageDoubleClick,
  onRequestThumbnails,
}: PhotoGroupsViewProps) {
  const { t } = useTranslation();
  const groups = useReviewStore((state) => state.groups[kind]);
  const suggestedRejects = useReviewStore((state) => state.suggestedRejects);
  const multiSelectedPaths = useLibraryStore((state) => state.multiSelectedPaths);
  const clearSelection = useLibraryStore((state) => state.clearSelection);
  const { queueThumbnailRequest } = useThumbnailRequestQueue(onRequestThumbnails);
  const shown = useMemo(() => visibleGroups(groups, imageList), [groups, imageList]);
  const selected = useMemo(() => new Set(multiSelectedPaths), [multiSelectedPaths]);
  const pending = useMemo(
    () => (kind === 'culling' ? pendingRejects(suggestedRejects, imageList).length : 0),
    [kind, suggestedRejects, imageList],
  );
  const photoCount = shown.reduce((sum, visible) => sum + visible.images.length, 0);

  if (shown.length === 0) {
    return (
      <div className="flex-1 flex flex-col items-center justify-center gap-3">
        <CopyCheck className="h-12 w-12 text-text-secondary" />
        <Text>{t(EMPTY_LABELS[kind])}</Text>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 flex flex-col" onClick={clearSelection}>
      <div className="px-4 pt-3 shrink-0 flex items-center justify-between gap-3 min-h-7">
        <Text variant={TextVariants.small} color={TextColors.secondary}>
          {t('library.duplicates.groups', { count: shown.length })} ·{' '}
          {t('library.duplicates.photos', { count: photoCount })}
        </Text>
        {pending > 0 && (
          <Button
            className="h-7 py-0! px-3! gap-1.5! text-xs! font-medium!"
            onClick={(event) => {
              event.stopPropagation();
              void rejectSuggested(imageList);
            }}
          >
            <Ban size={13} />
            {t('library.review.rejectSuggested', { count: pending })}
          </Button>
        )}
      </div>
      <div className="flex-1 min-h-0">
        <List
          className="custom-scrollbar"
          rowCount={shown.length}
          rowHeight={ROW_HEIGHT}
          rowComponent={GroupRow}
          rowProps={{
            groups: shown,
            selected,
            queueThumbnail: queueThumbnailRequest,
            onContextMenu,
            onImageClick,
            onImageDoubleClick,
          }}
        />
      </div>
    </div>
  );
}
