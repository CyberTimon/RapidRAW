import type { TFunction } from 'i18next';
import { Copy, Download, FileUp, ListChecks, Merge, Pencil, Scissors, Trash2 } from 'lucide-react';
import { OPTION_SEPARATOR, Option } from '../../types/ui';
import { Caption } from '../../types/video';
import { getVideo, setVideo } from '../../store/useVideoStore';
import {
  copyCaptionText,
  deleteAllCaptions,
  deleteCaptions,
  editCaptionItems,
  editCaptionText,
  mergeSelectedCaptions,
  selectAllCaptions,
  selectedCaptionIds,
} from '../../store/videoCaptions';
import { canMergeCaptions, nextCaptionId, splitCaption } from '../../utils/video/captions';
import { minItemDuration } from '../../utils/video/edit';

const menuTargets = (caption: Caption) => {
  const selected = selectedCaptionIds();
  if (selected.includes(caption.id)) return selected;
  setVideo({ selection: [caption.id] });
  return [caption.id];
};

export const captionOptions = (t: TFunction, caption: Caption): Array<Option> => {
  const { project, playhead } = getVideo();
  if (!project) return [];
  const items = project.captions?.items ?? [];
  const minimum = minItemDuration(project.settings.fps);
  const targets = menuTargets(caption);
  const isSingle = targets.length === 1;
  const canSplit =
    isSingle && playhead - caption.start >= minimum && caption.start + caption.duration - playhead >= minimum;
  const next = nextCaptionId(items, caption.id);
  const merged = isSingle ? (next ? [caption.id, next] : []) : targets;
  return [
    { icon: Pencil, label: t('video.captions.editText'), onClick: () => editCaptionText(caption) },
    {
      icon: Scissors,
      label: t('video.captions.splitAtPlayhead'),
      disabled: !canSplit,
      onClick: () => editCaptionItems((list) => splitCaption(list, caption.id, playhead, minimum)),
    },
    {
      icon: Merge,
      label: isSingle ? t('video.captions.mergeWithNext') : t('video.captions.mergeSelected'),
      disabled: !canMergeCaptions(items, merged),
      onClick: () => mergeSelectedCaptions(merged),
    },
    { type: OPTION_SEPARATOR },
    {
      icon: Trash2,
      label: isSingle ? t('video.captions.delete') : t('video.captions.deleteSelected'),
      isDestructive: true,
      onClick: () => deleteCaptions(targets),
      shortcut: 'video_delete',
    },
  ];
};

export const captionListOptions = (t: TFunction): Array<Option> => {
  const isEmpty = (getVideo().project?.captions?.items.length ?? 0) === 0;
  return [
    { icon: ListChecks, label: t('video.captions.selectAll'), disabled: isEmpty, onClick: selectAllCaptions },
    { icon: Copy, label: t('video.captions.copyText'), disabled: isEmpty, onClick: copyCaptionText },
    { type: OPTION_SEPARATOR },
    {
      icon: Trash2,
      label: t('video.captions.deleteAll'),
      disabled: isEmpty,
      isDestructive: true,
      onClick: deleteAllCaptions,
    },
  ];
};

export const captionFileOptions = (
  t: TFunction,
  { busy, onImport, onExport }: { busy: boolean; onImport(): void; onExport(format: 'srt' | 'vtt'): void },
): Array<Option> => {
  const isEmpty = (getVideo().project?.captions?.items.length ?? 0) === 0;
  return [
    { icon: FileUp, label: t('video.captions.import'), disabled: busy, onClick: onImport },
    { type: OPTION_SEPARATOR },
    { icon: Download, label: t('video.captions.exportSrt'), disabled: isEmpty, onClick: () => onExport('srt') },
    { icon: Download, label: t('video.captions.exportVtt'), disabled: isEmpty, onClick: () => onExport('vtt') },
  ];
};
