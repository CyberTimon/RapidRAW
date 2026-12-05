import { Ban, Flag } from 'lucide-react';
import { ImageFile, ImageFlag } from '../types/library';
import { COLOR_LABELS } from './adjustments';

export const FLAG_ICONS = {
  [ImageFlag.Pick]: Flag,
  [ImageFlag.Reject]: Ban,
};

const COLOR_VIEW_PREFIX = 'color:';

// A source view narrows the current folder (and its subfolders) to one flag or one color label.
// A color view uses the same text as the image's color tag, e.g. "color:red".
export type ColorView = `color:${string}`;
export type SourceView = ImageFlag | ColorView;

export const colorView = (color: string): ColorView => `${COLOR_VIEW_PREFIX}${color}`;

export const colorOfView = (view: SourceView | null | undefined): string | null =>
  view?.startsWith(COLOR_VIEW_PREFIX) ? view.slice(COLOR_VIEW_PREFIX.length) : null;

export const isSourceView = (value: unknown): value is SourceView =>
  value === ImageFlag.Pick ||
  value === ImageFlag.Reject ||
  (typeof value === 'string' && COLOR_LABELS.some((label) => colorView(label.name) === value));

const colorTagOf = (tags: Array<string> | null | undefined) =>
  tags?.find((tag) => tag.startsWith(COLOR_VIEW_PREFIX))?.slice(COLOR_VIEW_PREFIX.length) || undefined;

export const matchesSourceView = (
  view: SourceView,
  flag: ImageFlag | null | undefined,
  tags: Array<string> | null | undefined,
): boolean => {
  const color = colorOfView(view);
  return color === null ? flag === view : colorTagOf(tags) === color;
};

export interface ScopeMark {
  flag?: ImageFlag;
  color?: string;
  // The RAW+JPEG group the image belongs to (its `group_id`), so a grouped pair counts once.
  group?: string;
}

export type ScopeFlags = Record<string, ScopeMark>;

const scopeMarkOf = (image: ImageFile): ScopeMark | null => {
  const color = colorTagOf(image.tags);
  if (!image.flag && !color) return null;
  return {
    ...(image.flag ? { flag: image.flag } : {}),
    ...(color ? { color } : {}),
    ...(image.group_id ? { group: image.group_id } : {}),
  };
};

export const getScopeFlags = (files: ImageFile[]): ScopeFlags => {
  const scopeFlags: ScopeFlags = {};
  for (const file of files) {
    const mark = scopeMarkOf(file);
    if (mark) scopeFlags[file.path] = mark;
  }
  return scopeFlags;
};

// The loaded image list is always newer than the scan, so it wins for the images it contains.
export const countFlaggedImages = (
  scopeFlags: ScopeFlags | null,
  imageList: ImageFile[],
  view: SourceView,
  countGroupsOnce = false,
): number | null => {
  if (!scopeFlags) return null;

  const marks = new Map<string, ScopeMark>(Object.entries(scopeFlags));
  for (const image of imageList) {
    const mark = scopeMarkOf(image);
    if (mark) marks.set(image.path, mark);
    else marks.delete(image.path);
  }

  // With grouping on, the RAW and JPEG of one shot show as one image, so they count as one.
  const counted = new Set<string>();
  for (const [path, mark] of marks) {
    if (matchesSourceView(view, mark.flag, mark.color ? [`${COLOR_VIEW_PREFIX}${mark.color}`] : null)) {
      counted.add(countGroupsOnce && mark.group ? `group:${mark.group}` : path);
    }
  }
  return counted.size;
};

export const getImageFlag = (imageList: ImageFile[], path?: string | null): ImageFlag | null =>
  imageList.find((image) => image.path === path)?.flag ?? null;
