import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Merge, Trash2 } from 'lucide-react';
import { Caption } from '../../types/video';
import { getVideo, useProjectFps, useVideoStore } from '../../store/useVideoStore';
import { deleteCaptions, editCaptionItems, mergeSelectedCaptions, updateCaption } from '../../store/videoCaptions';
import { canMergeCaptions, captionLimits, withCaptionDuration, withCaptionStart } from '../../utils/video/captions';
import { minItemDuration } from '../../utils/video/edit';
import { ActionButton, InspectorSection, TextBox, TimecodeRow } from './inspector/InspectorControls';

export const useCaptionText = (caption: Caption) => {
  const [blank, setBlank] = useState<string | null>(null);
  return {
    value: blank ?? caption.text,
    onChange: (text: string) => {
      const isBlank = !text.trim();
      setBlank(isBlank ? text : null);
      if (!isBlank) updateCaption(caption.id, { text }, `caption:${caption.id}`);
    },
    onBlur: () => setBlank(null),
  };
};

export default function CaptionInspector({ caption }: { caption: Caption }) {
  const { t } = useTranslation();
  const fps = useProjectFps();
  const text = useCaptionText(caption);
  const minimum = minItemDuration(fps);
  const end = caption.start + caption.duration;
  const limits = () => captionLimits(getVideo().project?.captions?.items ?? [], caption.id);

  const setStart = (value: number) => {
    const start = Math.min(end - minimum, Math.max(limits().earliest, value));
    if (start !== caption.start)
      editCaptionItems((items) => items.map((item) => (item.id === caption.id ? withCaptionStart(item, start) : item)));
  };

  const setEnd = (value: number) => {
    const next = Math.max(caption.start + minimum, Math.min(limits().latest, value));
    if (next !== end)
      editCaptionItems((items) =>
        items.map((item) => (item.id === caption.id ? withCaptionDuration(item, next - item.start) : item)),
      );
  };

  return (
    <>
      <InspectorSection id="caption" title={t('video.inspector.text')}>
        <TextBox value={text.value} onChange={text.onChange} onBlur={text.onBlur} />
      </InspectorSection>
      <InspectorSection id="timing" title={t('video.inspector.timing')}>
        <TimecodeRow label={t('video.inspector.start')} value={caption.start} fps={fps} onChange={setStart} />
        <TimecodeRow label={t('video.inspector.end')} value={end} fps={fps} onChange={setEnd} />
      </InspectorSection>
    </>
  );
}

export function CaptionSelectionInspector({ ids }: { ids: Array<string> }) {
  const { t } = useTranslation();
  const canMerge = useVideoStore((state) => canMergeCaptions(state.project?.captions?.items ?? [], ids));
  return (
    <InspectorSection id="captions-selection" title={t('video.captions.title')}>
      <div className="flex flex-col gap-2">
        <ActionButton
          icon={Merge}
          label={t('video.captions.mergeSelected')}
          disabled={!canMerge}
          onClick={() => mergeSelectedCaptions(ids)}
        />
        <ActionButton icon={Trash2} label={t('video.captions.deleteSelected')} onClick={() => deleteCaptions(ids)} />
      </div>
    </InspectorSection>
  );
}
