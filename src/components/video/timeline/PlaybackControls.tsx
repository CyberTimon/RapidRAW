import { memo } from 'react';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import { Check, MonitorPlay } from 'lucide-react';
import { OPTION_SEPARATOR, Option } from '../../../types/ui';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { PlaybackQuality, getVideo, setVideo, useVideoStore } from '../../../store/useVideoStore';
import { requestProgramFrame } from '../../../store/videoView';

const QUALITIES: Array<PlaybackQuality> = ['auto', 'full', 'half', 'quarter'];

export const preventFocus = (event: React.MouseEvent) => event.preventDefault();

export const playbackOptions = (t: TFunction, proxies = true): Array<Option> => {
  const { playbackQuality, useProxies } = getVideo();
  return [
    ...QUALITIES.map((option) => ({
      icon: option === playbackQuality ? Check : undefined,
      label: t(`video.timeline.quality.${option}`),
      onClick: () => {
        setVideo({ playbackQuality: option });
        void requestProgramFrame();
      },
    })),
    ...(proxies
      ? [
          { type: OPTION_SEPARATOR },
          {
            icon: useProxies ? Check : undefined,
            label: t('video.timeline.useProxies'),
            onClick: () => {
              setVideo({ useProxies: !useProxies });
              void requestProgramFrame();
            },
          },
        ]
      : []),
  ];
};

export const PlaybackMenuButton = memo(function PlaybackMenuButton({ proxies = true }: { proxies?: boolean }) {
  const { t } = useTranslation();
  const { showMenuAt } = useContextMenu();
  const quality = useVideoStore((s) => s.playbackQuality);
  const open = (event: React.MouseEvent) => {
    const rect = event.currentTarget.getBoundingClientRect();
    showMenuAt(rect, playbackOptions(t, proxies));
  };
  return (
    <button
      className="h-8 px-2 shrink-0 flex items-center gap-1.5 rounded-md text-text-secondary hover:bg-surface hover:text-text-primary transition-colors"
      onMouseDown={preventFocus}
      onClick={open}
      data-tooltip={t('video.timeline.playbackSettings')}
      aria-label={t('video.timeline.playbackSettings')}
    >
      <MonitorPlay size={16} />
      <span className="text-xs">{t(`video.timeline.qualityShort.${quality}`)}</span>
    </button>
  );
});
