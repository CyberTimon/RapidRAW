import type { ReactNode } from 'react';
import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import { Layers, Loader2, Pause, SlidersHorizontal, Star as StarIcon } from 'lucide-react';
import Text from '../../ui/Text';
import { TextColors, TextVariants } from '../../../types/typography';
import { ImageFlag } from '../../../types/library';
import { COLOR_LABELS } from '../../../utils/adjustments';
import FlagBadges from './FlagBadges';

interface ThumbnailRingProps {
  isActive: boolean;
  isSelected: boolean;
  isForcedHover?: boolean;
}

export function ThumbnailRing({ isActive, isSelected, isForcedHover = false }: ThumbnailRingProps) {
  return (
    <div
      className={clsx(
        'absolute inset-0 rounded-md pointer-events-none z-30 transition-all duration-150',
        isActive
          ? 'inset-ring-3 inset-ring-accent ring-5 ring-inset ring-bg-primary'
          : isForcedHover
            ? 'ring-2 ring-inset ring-hover-color'
            : isSelected
              ? 'ring-2 ring-inset ring-gray-400'
              : 'group-hover:ring-2 group-hover:ring-inset group-hover:ring-hover-color',
      )}
    />
  );
}

interface ThumbnailBadgesProps {
  rating: number;
  flag: ImageFlag | null;
  color?: string;
  isEdited?: boolean;
  groupLabel?: string;
  aiPending?: boolean;
  aiPaused?: boolean;
  children?: ReactNode;
}

const shown = (visible: boolean, width: string) =>
  visible ? `${width} opacity-100 scale-100` : 'max-w-0 opacity-0 scale-75 pointer-events-none';

export function ThumbnailBadges({
  rating,
  flag,
  color,
  isEdited = false,
  groupLabel,
  aiPending = false,
  aiPaused = false,
  children,
}: ThumbnailBadgesProps) {
  const { t } = useTranslation();
  const colorLabel = COLOR_LABELS.find((label) => label.name === color);
  const hasColorLabel = !!colorLabel;
  const hasRating = rating > 0 && flag !== ImageFlag.Reject;
  const hasGroup = !!groupLabel;
  const hasOtherBadge = isEdited || hasColorLabel || hasRating || !!flag || hasGroup;
  const hasAnyOverlay = hasOtherBadge || aiPending;

  return (
    <>
      <div
        className={clsx(
          'absolute top-0 right-0 w-1/2 h-1/2 bg-linear-to-bl from-black/20 via-black/0 to-transparent pointer-events-none z-0 transition-opacity duration-200 ease-in-out',
          hasAnyOverlay ? 'opacity-100' : 'opacity-0',
        )}
      />
      <div className="absolute top-1.5 right-1.5 flex items-center justify-end gap-1 z-10 pointer-events-none">
        <div
          className={clsx(
            'rounded-full h-5 px-1.5 flex items-center justify-center gap-0 shadow-md bg-black/30 pointer-events-auto transition-all duration-200 ease-out origin-top-right',
            hasAnyOverlay ? 'opacity-100 scale-100' : 'opacity-0 scale-90 pointer-events-none',
          )}
        >
          <div
            className={clsx(
              'text-white flex items-center transition-all duration-200 ease-out overflow-hidden',
              shown(isEdited, 'max-w-3'),
            )}
          >
            <SlidersHorizontal size={12} />
          </div>

          <div
            className={clsx(
              'flex items-center justify-center shrink-0 transition-all duration-200 ease-out overflow-hidden',
              shown(hasColorLabel, 'max-w-3'),
              hasColorLabel && isEdited ? 'ml-1.5' : 'ml-0',
            )}
          >
            <div
              className="w-3 h-3 rounded-full transition-colors duration-200"
              style={{ backgroundColor: colorLabel ? colorLabel.color : 'transparent' }}
            />
          </div>

          <div
            className={clsx(
              'flex items-center gap-0.5 shrink-0 transition-all duration-200 ease-out overflow-hidden',
              shown(hasRating, 'max-w-7'),
              hasRating && (isEdited || hasColorLabel) ? 'ml-1.5' : 'ml-0',
            )}
          >
            <Text variant={TextVariants.small} color={TextColors.white}>
              {rating}
            </Text>
            <StarIcon size={12} className="text-white fill-white" />
          </div>

          <FlagBadges flag={flag} hasPrecedingBadge={isEdited || hasColorLabel || hasRating} />

          <div
            className={clsx(
              'flex items-center shrink-0 transition-all duration-200 ease-out overflow-hidden',
              shown(hasGroup, 'max-w-4'),
              hasGroup && (isEdited || hasColorLabel || hasRating || !!flag) ? 'ml-1.5' : 'ml-0',
            )}
            data-tooltip={groupLabel}
          >
            <Layers size={12} className="text-white" />
          </div>

          <div
            className={clsx(
              'flex items-center shrink-0 transition-all duration-200 ease-out overflow-hidden',
              shown(aiPending, 'max-w-4'),
              aiPending && hasOtherBadge ? 'ml-1.5' : 'ml-0',
            )}
            data-tooltip={t(aiPaused ? 'library.aiJobs.thumbnailPaused' : 'library.aiJobs.thumbnailPending')}
          >
            {aiPaused ? (
              <Pause size={12} className="text-white" />
            ) : (
              <Loader2 size={12} className={clsx('text-white', aiPending && 'animate-spin')} />
            )}
          </div>
        </div>
        {children}
      </div>
    </>
  );
}
