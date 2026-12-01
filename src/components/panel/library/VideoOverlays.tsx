import clsx from 'clsx';
import { Clapperboard, Video, type LucideIcon } from 'lucide-react';
import Text from '../../ui/Text';
import { TextColors, TextVariants } from '../../../types/typography';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useProcessStore } from '../../../store/useProcessStore';
import { videoFacts } from '../../../utils/exif';
import { SkimFit, SkimPreview } from '../../video/mediaPool/MediaSkim';

export const useVideoDuration = (path: string, enabled: boolean) =>
  useLibraryStore((state) => (enabled ? (videoFacts(state.exifByPath[path])?.duration ?? '') : ''));

export function VideoBadge({
  project = false,
  icon,
  duration = '',
  accent = false,
  className,
}: {
  project?: boolean;
  icon?: LucideIcon;
  duration?: string;
  accent?: boolean;
  className?: string;
}) {
  const Icon = icon ?? (project ? Clapperboard : Video);
  return (
    <div
      className={clsx(
        'rounded-full h-5 flex items-center justify-center gap-1 shadow-md',
        accent ? 'bg-accent' : 'bg-black/40',
        duration ? 'px-1.5' : 'w-5',
        className,
      )}
    >
      <Icon size={12} className={clsx('shrink-0', accent ? 'text-button-text' : 'text-white')} />
      {duration && (
        <Text
          variant={TextVariants.small}
          color={accent ? TextColors.button : TextColors.white}
          className="tabular-nums"
        >
          {duration}
        </Text>
      )}
    </div>
  );
}

export function VideoSkim({ path, fit, className }: { path: string; fit: SkimFit; className?: string }) {
  const thumbnail = useProcessStore((state) => state.thumbnails[path]);
  return <SkimPreview path={path} kind="video" fit={fit} revision={thumbnail} graded className={className} />;
}
