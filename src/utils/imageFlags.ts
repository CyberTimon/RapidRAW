import { Ban, Flag } from 'lucide-react';
import { ImageFile, ImageFlag } from '../types/library';

export const FLAG_ICONS = {
  [ImageFlag.Pick]: Flag,
  [ImageFlag.Reject]: Ban,
};

const imageIndexes = new WeakMap<ImageFile[], Map<string, number>>();

export const findImageIndex = (imageList: ImageFile[], path?: string | null): number => {
  if (!path) return -1;
  let index = imageIndexes.get(imageList);
  if (!index) {
    index = new Map();
    for (let i = 0; i < imageList.length; i++) if (!index.has(imageList[i].path)) index.set(imageList[i].path, i);
    imageIndexes.set(imageList, index);
  }
  return index.get(path) ?? -1;
};

export const findImage = (imageList: ImageFile[], path?: string | null): ImageFile | undefined =>
  imageList[findImageIndex(imageList, path)];

export const getImageFlag = (imageList: ImageFile[], path?: string | null): ImageFlag | null =>
  findImage(imageList, path)?.flag ?? null;
