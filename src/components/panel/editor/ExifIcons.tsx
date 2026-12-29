import React from 'react';
import type { ComponentType, SVGProps } from 'react';
import { Binary, Film, Gauge, Scan, Timer } from 'lucide-react';
import type { TFunction } from 'i18next';
import { Exif, VideoFacts, formatAperture, formatFocalLength, videoFacts } from '../../../utils/exif';

const iconProps = {
  width: 16,
  height: 16,
  viewBox: '0 0 24 24',
  fill: 'none',
  stroke: 'currentColor',
  strokeWidth: 2,
  strokeLinecap: 'round' as const,
  strokeLinejoin: 'round' as const,
};

type ExifIconProps = SVGProps<SVGSVGElement>;

export const IconAperture = (props: ExifIconProps) => (
  <svg {...iconProps} {...props}>
    <circle cx="12" cy="12" r="10" />
    <path d="M14.31 8l5.74 9.94M9.69 8h11.48M7.38 12l5.74-9.94M9.69 16L3.95 6.06M14.31 16H2.83M16.62 12l-5.74 9.94" />
  </svg>
);

export const IconShutter = (props: ExifIconProps) => (
  <svg {...iconProps} {...props}>
    <circle cx="12" cy="12" r="10" />
    <path d="M12 12V7" />
    <path d="M12 2v2" />
    <path d="M12 22v-2" />
    <path d="M22 12h-2" />
    <path d="M2 12h2" />
    <path d="M19.07 4.93l-1.41 1.41" />
    <path d="M6.34 17.66l-1.41 1.41" />
    <path d="M19.07 19.07l-1.41-1.41" />
    <path d="M6.34 6.34L4.93 4.93" />
  </svg>
);

export const IconIso = (props: ExifIconProps) => (
  <svg {...iconProps} {...props}>
    <rect x="2" y="4" width="20" height="16" rx="2" />
    <circle cx="12" cy="12" r="3" />
    <path d="M6 8h.01M6 16h.01M18 8h.01M18 16h.01" />
  </svg>
);

export const IconFocalLength = (props: ExifIconProps) => (
  <svg {...iconProps} {...props}>
    <path d="M2 12L22 12" />
    <path d="M17 12a5 5 0 0 0-5-5 5 5 0 0 0-5 5" />
    <path d="M2 12l6 8" />
    <path d="M22 12l-6 8" />
  </svg>
);

export const IconCalendar = (props: ExifIconProps) => (
  <svg {...iconProps} {...props}>
    <rect x="3" y="4" width="18" height="18" rx="2" ry="2" />
    <line x1="16" y1="2" x2="16" y2="6" />
    <line x1="8" y1="2" x2="8" y2="6" />
    <line x1="3" y1="10" x2="21" y2="10" />
  </svg>
);

export const IconClock = (props: ExifIconProps) => (
  <svg {...iconProps} {...props}>
    <circle cx="12" cy="12" r="10" />
    <polyline points="12 6 12 12 16 14" />
  </svg>
);

export const IconLens = (props: ExifIconProps) => (
  <svg {...iconProps} {...props}>
    <circle cx="12" cy="12" r="10" />
    <circle cx="12" cy="12" r="5" />
    <path d="M12 7a5 5 0 0 1 5 5" strokeWidth="1.5" strokeOpacity="0.4" />
  </svg>
);

export const IconCamera = (props: ExifIconProps) => (
  <svg {...iconProps} {...props}>
    <path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z" />
    <circle cx="12" cy="13" r="4" />
  </svg>
);
export interface ExifItem {
  key: string;
  icon: ComponentType<{ className?: string }>;
  value: string;
  tooltip: string;
}

const VIDEO_FACTS = [
  { key: 'duration', icon: Timer, label: 'video.inspector.duration' },
  { key: 'resolution', icon: Scan, label: 'video.inspector.resolution' },
  { key: 'frameRate', icon: Film, label: 'video.inspector.frameRate' },
  { key: 'codec', icon: Binary, label: 'video.inspector.codec' },
  { key: 'bitRate', icon: Gauge, label: 'video.export.bitrate' },
] as const;

export const videoFactItems = (facts: Partial<VideoFacts>, t: TFunction, skip?: keyof VideoFacts): Array<ExifItem> =>
  VIDEO_FACTS.filter(({ key }) => key !== skip).map(({ key, icon, label }) => ({
    key,
    icon,
    value: facts[key] ?? '',
    tooltip: t(label),
  }));

export const photoItems = (exif: Exif, t: TFunction): Array<ExifItem> => [
  {
    key: 'shutter',
    icon: IconShutter,
    value: exif?.ExposureTime ?? '',
    tooltip: t('editor.toolbar.tooltips.shutterSpeed'),
  },
  {
    key: 'aperture',
    icon: IconAperture,
    value: formatAperture(exif?.FNumber),
    tooltip: t('editor.toolbar.tooltips.aperture'),
  },
  {
    key: 'iso',
    icon: IconIso,
    value: exif?.PhotographicSensitivity || exif?.ISOSpeedRatings || exif?.ISO || '',
    tooltip: t('editor.toolbar.tooltips.iso'),
  },
  {
    key: 'focal',
    icon: IconFocalLength,
    value: formatFocalLength(exif?.FocalLengthIn35mmFilm || exif?.FocalLength),
    tooltip: t('editor.toolbar.tooltips.focalLength'),
  },
];

export const exifItems = (exif: Exif, t: TFunction, skip?: keyof VideoFacts): Array<ExifItem> => {
  const facts = videoFacts(exif);
  return facts ? videoFactItems(facts, t, skip) : photoItems(exif, t);
};
