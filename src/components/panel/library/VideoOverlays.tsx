import clsx from 'clsx';
import { Clapperboard, Video } from 'lucide-react';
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
  duration = '',
  className,
}: {
  project?: boolean;
  duration?: string;
  className?: string;
}) {
  const Icon = project ? Clapperboard : Video;
  return (
    <div
      className={clsx(
        'rounded-full h-5 flex items-center justify-center gap-1 bg-black/40 shadow-md',
        duration ? 'px-1.5' : 'w-5',
        className,
      )}
    >
      <Icon size={12} className="text-white shrink-0" />
      {duration && (
        <Text variant={TextVariants.small} color={TextColors.white} className="tabular-nums">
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
