export const formatFocalLength = (value: string | number | null | undefined) => {
  const text = value === null || value === undefined ? '' : String(value).trim();
  if (!text) return '';
  return text.endsWith('mm') ? text : `${text} mm`;
};

export type Exif = Record<string, string> | null | undefined;

export const formatAperture = (value: string | number | null | undefined) => {
  const text = value === null || value === undefined ? '' : String(value).trim();
  if (!text) return '';
  return text.toLowerCase().startsWith('f') ? text : `f/${text}`;
};

export const captureMoment = (exif: Exif) => {
  const [day, clock] = exif?.DateTimeOriginal?.split(' ') ?? [];
  const [hours, minutes] = clock?.split(':') ?? [];
  return { date: day ? day.replace(/:/g, '-') : null, time: clock ? `${hours}:${minutes}` : null };
};

export interface VideoFacts {
  duration: string;
  resolution: string;
  frameRate: string;
  codec: string;
  bitRate: string;
}

export const videoFacts = (exif: Exif): VideoFacts | null => {
  if (!exif?.FrameRate && !exif?.VideoCodec) return null;
  const { PixelXDimension: width, PixelYDimension: height } = exif;
  return {
    duration: exif.Duration?.replace(/\.\d+$/, '') ?? '',
    resolution: width && height ? `${width}×${height}` : '',
    frameRate: exif.FrameRate?.replace(/\s*\(.*\)$/, '') ?? '',
    codec: exif.VideoCodec ?? '',
    bitRate: exif.BitRate ?? '',
  };
};
