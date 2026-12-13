import { Ban, Flag } from 'lucide-react';
import { ImageFile, ImageFlag } from '../types/library';

export const FLAG_ICONS = {
  [ImageFlag.Pick]: Flag,
  [ImageFlag.Reject]: Ban,
};

const imageIndexes = new WeakMap<ImageFile[], Map<string, ImageFile>>();

export const findImage = (imageList: ImageFile[], path?: string | null): ImageFile | undefined => {
  if (!path) return undefined;
  let index = imageIndexes.get(imageList);
  if (!index) {
    index = new Map();
    for (const image of imageList) if (!index.has(image.path)) index.set(image.path, image);
    imageIndexes.set(imageList, index);
  }
  return index.get(path);
};

export const getImageFlag = (imageList: ImageFile[], path?: string | null): ImageFlag | null =>
  findImage(imageList, path)?.flag ?? null;
