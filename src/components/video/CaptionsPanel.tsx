import { memo, useEffect, useMemo, useRef, useState } from 'react';
import type { MouseEvent as ReactMouseEvent, RefObject } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open, save } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { AudioLines, Bold, Ellipsis, Plus, Trash2 } from 'lucide-react';
import FontPicker from '../ui/FontPicker';
import SegmentedControl, { type SegmentedOption } from '../ui/SegmentedControl';
import Slider from '../ui/Slider';
import Switch from '../ui/Switch';
import PanelHeader from '../ui/PanelHeader';
import Text from '../ui/Text';
import { TextColors, TextVariants } from '../../types/typography';
import { OPTION_SEPARATOR } from '../../types/ui';
import { Invokes } from '../../types/invokes';
import { Caption, CaptionLength, CaptionStyle } from '../../types/video';
import { useContextMenu } from '../../context/ContextMenuContext';
import { SelectionPick, getVideo, setPlayhead, useProjectFps, useVideoStore } from '../../store/useVideoStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import {
  selectAiModelDownloadProgress,
  selectAiModelDownloadStatus,
  useProcessStore,
} from '../../store/useProcessStore';
import {
  cancelTranscription,
  captionOptionsOf,
  clearCaptionEditRequest,
  deleteCaptions,
  editCaptionText,
  editCaptions,
  generateCaptions,
  importCaptionFile,
  pickCaption,
  selectCaption,
  setCaptionOptions,
  useCaptionEditRequest,
  useCaptionEditTarget,
  useCaptionJob,
} from '../../store/videoCaptions';
import {
  DEFAULT_CAPTION_LENGTH,
  DEFAULT_CAPTION_STYLE,
  DEFAULT_HIGHLIGHT_COLOR,
  SUBTITLE_EXTENSIONS,
  captionAt,
  captionRoom,
  formatSrt,
  formatVtt,
  sortedCaptions,
} from '../../utils/video/captions';
import { minItemDuration } from '../../utils/video/edit';
import { formatTimecode, secondsToTicks, snapTicks } from '../../utils/video/time';
import { showError } from '../../utils/errors';
import {
  ActionButton,
  AutoTextArea,
  FieldRow,
  IconToggle,
  InspectorSection,
  Toolbar,
  ToolbarDivider,
  clipboardMenu,
} from './inspector/InspectorControls';
import { CaseToggles, TextLookFields } from './inspector/TextStyleFields';
import { JobProgress } from './TrackControls';
import { useCaptionText } from './CaptionInspector';
import { captionFileOptions, captionListOptions, captionOptions } from './captionMenus';

const CAPTION_SECONDS = 2;
const LENGTHS: Array<CaptionLength> = ['lines', 'line', 'short'];
const FOLLOW_MARGIN = 48;
const FOLLOW_ANCHOR = 0.3;
const LIST_IN_FOCUS = 0.4;
const GLIDE_MIN_MS = 140;
const GLIDE_MAX_MS = 320;
const GLIDE_MS_PER_PX = 0.25;

interface RowBox {
  top: number;
  bottom: number;
  height: number;
  scrollTop: number;
}

const isVisible = (box: RowBox) => box.bottom > 0 && box.top < box.height;

const useCaptionFollow = (scroller: RefObject<HTMLDivElement | null>, list: RefObject<HTMLDivElement | null>) => {
  const frame = useRef(0);
  useEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const stop = () => cancelAnimationFrame(frame.current);
    element.addEventListener('wheel', stop, { passive: true });
    element.addEventListener('pointerdown', stop);
    return () => {
      stop();
      element.removeEventListener('wheel', stop);
      element.removeEventListener('pointerdown', stop);
    };
  }, [scroller]);

  return useMemo(() => {
    const glide = (target: number) => {
      const element = scroller.current;
      if (!element) return;
      cancelAnimationFrame(frame.current);
      const from = element.scrollTop;
      const distance = Math.max(0, Math.min(target, element.scrollHeight - element.clientHeight)) - from;
      if (Math.abs(distance) < 1) return;
      const duration = Math.min(GLIDE_MAX_MS, GLIDE_MIN_MS + Math.abs(distance) * GLIDE_MS_PER_PX);
      const begin = performance.now();
      const step = (now: number) => {
        const progress = Math.min(1, (now - begin) / duration);
        element.scrollTop = from + distance * (1 - (1 - progress) ** 3);
        if (progress < 1) frame.current = requestAnimationFrame(step);
      };
      frame.current = requestAnimationFrame(step);
    };
    const rowBox = (id: string): RowBox | null => {
      const element = scroller.current;
      const row = list.current?.querySelector<HTMLElement>(`[data-caption="${CSS.escape(id)}"]`);
      if (!element || !row) return null;
      const view = element.getBoundingClientRect();
      const box = row.getBoundingClientRect();
      return {
        top: box.top - view.top,
        bottom: box.bottom - view.top,
        height: view.height,
        scrollTop: element.scrollTop,
      };
    };
    const isWatchingList = () => {
      const element = scroller.current;
      const rows = list.current;
      if (!element || !rows) return false;
      const listTop = rows.getBoundingClientRect().top - element.getBoundingClientRect().top;
      return listTop <= element.clientHeight * LIST_IN_FOCUS;
    };
    return {
      follow: (id: string, previous: string | null) => {
        if (!isWatchingList()) return;
        const before = previous ? rowBox(previous) : null;
        if (before && !isVisible(before)) return;
        const box = rowBox(id);
        if (box && (box.top > box.height * FOLLOW_ANCHOR || box.top < FOLLOW_MARGIN))
          glide(box.scrollTop + box.top - box.height * FOLLOW_ANCHOR);
      },
      reveal: (id: string, always = false) => {
        if (!always && !isWatchingList()) return;
        const box = rowBox(id);
        if (!box) return;
        if (box.top < FOLLOW_MARGIN) glide(box.scrollTop + box.top - FOLLOW_MARGIN);
        else if (box.bottom > box.height - FOLLOW_MARGIN)
          glide(box.scrollTop + box.bottom - box.height + FOLLOW_MARGIN);
      },
    };
  }, [scroller, list]);
};

const pickOf = (event: ReactMouseEvent): SelectionPick | null =>
  event.shiftKey ? 'range' : event.ctrlKey || event.metaKey ? 'toggle' : null;

const CaptionRow = memo(function CaptionRow({
  caption,
  isActive,
  isSelected,
}: {
  caption: Caption;
  isActive: boolean;
  isSelected: boolean;
}) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const fps = useProjectFps();
  const textRef = useRef<HTMLTextAreaElement>(null);
  const text = useCaptionText(caption);
  const isEditRequested = useCaptionEditRequest(caption.id);
  useEffect(() => {
    if (!isEditRequested) return;
    clearCaptionEditRequest();
    textRef.current?.focus({ preventScroll: true });
    textRef.current?.select();
  }, [isEditRequested]);
  return (
    <div
      data-caption={caption.id}
      className={clsx(
        'group rounded-md px-2.5 py-2 transition-colors',
        isActive || isSelected ? 'bg-card-active' : 'bg-surface hover:bg-card-active',
        isSelected && 'ring-1 ring-accent',
      )}
      onMouseDown={(event) => {
        const pick = pickOf(event);
        if (!pick || event.button !== 0) return;
        event.preventDefault();
        pickCaption(caption, pick);
      }}
      onClick={(event) => {
        if (pickOf(event) || event.target === textRef.current) return;
        pickCaption(caption, 'replace');
      }}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        showContextMenu(event.clientX, event.clientY, captionOptions(t, caption));
      }}
    >
      <div className="flex items-center gap-2 mb-1">
        <button
          className="text-[11px] tabular-nums text-text-secondary hover:text-text-primary"
          onClick={(event) => {
            if (pickOf(event)) return;
            event.stopPropagation();
            selectCaption(caption);
            setPlayhead(caption.start);
          }}
        >
          {formatTimecode(caption.start, fps)} – {formatTimecode(caption.start + caption.duration, fps)}
        </button>
        <button
          className="ml-auto p-1 rounded text-text-secondary opacity-0 group-hover:opacity-100 hover:text-red-400 transition-opacity"
          onClick={(event) => {
            event.stopPropagation();
            deleteCaptions([caption.id]);
          }}
          data-tooltip={t('video.captions.delete')}
          aria-label={t('video.captions.delete')}
        >
          <Trash2 size={13} />
        </button>
      </div>
      <AutoTextArea
        ref={textRef}
        className="w-full bg-transparent text-sm text-text-primary leading-snug outline-hidden"
        rows={1}
        value={text.value}
        onFocus={() => {
          if (!getVideo().selection.includes(caption.id)) selectCaption(caption);
        }}
        onChange={(event) => text.onChange(event.target.value)}
        onBlur={text.onBlur}
      />
    </div>
  );
});

function SpeechSection() {
  const { t } = useTranslation();
  const captions = useVideoStore((s) => s.project?.captions ?? null);
  const options = captionOptionsOf(captions);
  const job = useCaptionJob();
  const [isModelReady, setIsModelReady] = useState(true);
  useEffect(() => {
    if (job.running) return;
    let alive = true;
    invoke<boolean>(Invokes.VideoSpeechModelReady)
      .then((ready) => alive && setIsModelReady(ready))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [job.running]);
  const percent = Math.round(job.progress * 100);
  const downloadStatus = useProcessStore(selectAiModelDownloadStatus);
  const downloadProgress = useProcessStore(selectAiModelDownloadProgress);
  const lengthOptions: Array<SegmentedOption<CaptionLength>> = LENGTHS.map((id) => ({
    id,
    label: t(`video.captions.length.${id}`),
  }));
  return (
    <InspectorSection
      id="captions-speech"
      title={t('video.captions.speech')}
      menu={{
        reset: () => setCaptionOptions({ length: DEFAULT_CAPTION_LENGTH, keepFillers: false }),
      }}
    >
      <div className="mb-3">
        {job.running ? (
          <div className="h-9 flex flex-col justify-center">
            <JobProgress
              label={
                job.stage === 'download'
                  ? `${t('editor.masks.settings.aiModelDownloading')}${downloadStatus ?? ''}`
                  : t('video.captions.transcribing', { percent })
              }
              progress={job.stage === 'download' ? downloadProgress : job.progress}
              onCancel={cancelTranscription}
            />
          </div>
        ) : (
          <ActionButton
            icon={AudioLines}
            label={t('video.captions.generate')}
            tooltip={[t('video.captions.generateHint'), !isModelReady && t('video.captions.modelHint')]
              .filter(Boolean)
              .join(' ')}
            onClick={generateCaptions}
          />
        )}
      </div>
      <div className="mb-3">
        <Text variant={TextVariants.label} className="block mb-2 select-none">
          {t('video.captions.lengthLabel')}
        </Text>
        <SegmentedControl<CaptionLength>
          options={lengthOptions}
          value={options.length}
          disabled={job.running}
          onChange={(length) => setCaptionOptions({ length })}
        />
      </div>
      <Switch
        label={t('video.captions.removeFillers')}
        tooltip={t('video.captions.removeFillersHint')}
        checked={!options.keepFillers}
        disabled={job.running}
        onChange={(remove: boolean) => setCaptionOptions({ keepFillers: !remove })}
      />
    </InspectorSection>
  );
}

function CaptionStyleSection() {
  const { t } = useTranslation();
  const style = useVideoStore((s) => s.project?.captions?.style ?? DEFAULT_CAPTION_STYLE);
  const setStyle = (patch: Partial<CaptionStyle>, key: string | null) =>
    editCaptions(
      (current) => ({ ...current, style: { ...current.style, ...patch } }),
      key ? `captionStyle:${key}` : undefined,
    );
  return (
    <InspectorSection
      id="captions-style"
      title={t('video.captions.style')}
      menu={clipboardMenu(
        'captionStyle',
        () => style,
        (next) => editCaptions((current) => ({ ...current, style: next })),
        () => editCaptions((current) => ({ ...current, style: DEFAULT_CAPTION_STYLE })),
      )}
    >
      <FieldRow label={t('video.inspector.font')}>
        <FontPicker value={style.font ?? null} onChange={(font) => setStyle({ font }, null)} />
      </FieldRow>
      <Slider
        label={t('video.captions.size')}
        min={2}
        max={12}
        step={0.5}
        value={style.size * 100}
        defaultValue={DEFAULT_CAPTION_STYLE.size * 100}
        fillOrigin="min"
        suffix="%"
        onChange={(event) => setStyle({ size: Number(event.target.value) / 100 }, 'size')}
      />
      <Slider
        label={t('video.captions.position')}
        min={-50}
        max={50}
        step={1}
        value={Math.round(style.y * 100)}
        defaultValue={DEFAULT_CAPTION_STYLE.y * 100}
        suffix="%"
        onChange={(event) => setStyle({ y: Number(event.target.value) / 100 }, 'y')}
      />
      <Toolbar className="mb-3">
        <label className="w-7 h-7 shrink-0 flex items-center justify-center" data-tooltip={t('video.captions.color')}>
          <input
            type="color"
            className="w-5 h-5 p-0 border-none rounded-sm cursor-pointer bg-transparent"
            value={style.color}
            aria-label={t('video.captions.color')}
            onChange={(event) => setStyle({ color: event.target.value }, 'color')}
          />
        </label>
        <IconToggle
          icon={Bold}
          label={t('video.captions.bold')}
          isActive={style.bold}
          onClick={() => setStyle({ bold: !style.bold }, null)}
        />
        <ToolbarDivider />
        <CaseToggles value={style.textCase} onChange={(textCase) => setStyle({ textCase }, null)} />
      </Toolbar>
      <TextLookFields look={style} onChange={setStyle} />
      <div className="pt-3">
        <Switch
          label={t('video.captions.highlight')}
          checked={!!style.highlight}
          onChange={(highlight: boolean) => setStyle({ highlight }, null)}
        />
      </div>
      {style.highlight && (
        <Toolbar className="mt-3">
          <label
            className="w-7 h-7 shrink-0 flex items-center justify-center"
            data-tooltip={t('video.captions.highlightColor')}
          >
            <input
              type="color"
              className="w-5 h-5 p-0 border-none rounded-sm cursor-pointer bg-transparent"
              value={style.highlightColor ?? DEFAULT_HIGHLIGHT_COLOR}
              aria-label={t('video.captions.highlightColor')}
              onChange={(event) => setStyle({ highlightColor: event.target.value }, 'highlightColor')}
            />
          </label>
          <IconToggle
            icon={Bold}
            label={t('video.captions.highlightBold')}
            isActive={!!style.highlightBold}
            onClick={() => setStyle({ highlightBold: !style.highlightBold }, null)}
          />
        </Toolbar>
      )}
    </InspectorSection>
  );
}

function TranscriptSection({ items, scroller }: { items: Array<Caption>; scroller: RefObject<HTMLDivElement | null> }) {
  const { t } = useTranslation();
  const fps = useProjectFps();
  const minimum = minItemDuration(fps);
  const selection = useVideoStore((s) => s.selection);
  const activeId = useVideoStore((s) => captionAt(items, s.playhead)?.id ?? null);
  const canAdd = useVideoStore((s) => captionRoom(items, snapTicks(s.playhead, fps)) >= minimum);
  const isBusy = useCaptionJob().running;
  const editTarget = useCaptionEditTarget();
  const listRef = useRef<HTMLDivElement>(null);
  const { follow, reveal } = useCaptionFollow(scroller, listRef);
  const followed = useRef<string | null>(null);
  const selectedId = [...selection].reverse().find((id) => items.some((caption) => caption.id === id)) ?? null;

  useEffect(() => {
    if (!activeId) return;
    follow(activeId, followed.current);
    followed.current = activeId;
  }, [activeId, follow]);

  useEffect(() => {
    if (selectedId) reveal(selectedId);
  }, [selectedId, reveal]);

  useEffect(() => {
    if (editTarget) reveal(editTarget, true);
  }, [editTarget, reveal]);

  const addCaption = () => {
    const start = snapTicks(getVideo().playhead, fps);
    const room = captionRoom(items, start);
    if (room < minimum) return;
    const caption: Caption = {
      id: crypto.randomUUID(),
      start,
      duration: Math.min(room, snapTicks(secondsToTicks(CAPTION_SECONDS), fps)),
      text: t('video.captions.newCaption'),
    };
    editCaptions((current) => ({ ...current, enabled: true, items: [...current.items, caption] }));
    editCaptionText(caption);
  };

  return (
    <InspectorSection
      id="captions-list"
      title={t('video.captions.transcript')}
      menu={{ options: () => captionListOptions(t) }}
    >
      <ActionButton
        icon={Plus}
        label={t('video.captions.add')}
        disabled={isBusy || !canAdd}
        onClick={addCaption}
        className="mb-3"
      />
      {items.length === 0 ? (
        <Text color={TextColors.secondary} className="block text-center px-2 py-4">
          {t('video.captions.empty')}
        </Text>
      ) : (
        <div ref={listRef} className="space-y-1.5">
          {items.map((caption) => (
            <CaptionRow
              key={caption.id}
              caption={caption}
              isActive={caption.id === activeId}
              isSelected={selection.includes(caption.id)}
            />
          ))}
        </div>
      )}
    </InspectorSection>
  );
}

export default function CaptionsPanel() {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const captions = useVideoStore((s) => s.project?.captions ?? null);
  const captionItems = captions?.items;
  const items = useMemo(() => sortedCaptions(captionItems ?? []), [captionItems]);
  const isBusy = useCaptionJob().running;
  const isAiFree = useSettingsStore((s) => s.appSettings?.aiProvider === 'ai-free');
  const scrollRef = useRef<HTMLDivElement>(null);

  const importFile = async () => {
    const selected = await open({
      multiple: false,
      filters: [{ name: t('video.captions.subtitles'), extensions: SUBTITLE_EXTENSIONS }],
    });
    if (typeof selected === 'string') await importCaptionFile(selected);
  };

  const writeFile = (path: string, contents: string): Promise<void> =>
    invoke<void>(Invokes.VideoWriteSubtitles, { path, contents }).catch((err) =>
      showError('video.captions.exportFailed', err, { retry: () => void writeFile(path, contents) }),
    );

  const exportFile = async (format: 'srt' | 'vtt') => {
    const target = await save({
      filters: [{ name: t('video.captions.subtitles'), extensions: [format] }],
      defaultPath: `captions.${format}`,
    });
    if (!target) return;
    await writeFile(target, format === 'srt' ? formatSrt(items) : formatVtt(items));
  };

  const openMenu = (event: ReactMouseEvent) => {
    const rect = event.currentTarget.getBoundingClientRect();
    showContextMenu(rect.left, rect.bottom + 4, [
      ...captionFileOptions(t, {
        busy: isBusy,
        onImport: () => void importFile(),
        onExport: (format) => void exportFile(format),
      }),
      { type: OPTION_SEPARATOR },
      ...captionListOptions(t),
    ]);
  };

  return (
    <div className="flex flex-col h-full">
      <PanelHeader title={t('video.captions.title')}>
        {items.length > 0 && (
          <Switch
            label={t('video.captions.show')}
            checked={captions?.enabled ?? false}
            onChange={(enabled) => editCaptions((current) => ({ ...current, enabled }))}
          />
        )}
        <button
          className="p-2 rounded-full hover:bg-surface transition-colors"
          onClick={openMenu}
          data-tooltip={t('ui.toolbar.more')}
          aria-label={t('ui.toolbar.more')}
        >
          <Ellipsis size={18} />
        </button>
      </PanelHeader>
      <div ref={scrollRef} className="grow overflow-y-auto custom-scrollbar p-3 flex flex-col gap-2">
        {!isAiFree && <SpeechSection />}
        {items.length > 0 && <CaptionStyleSection />}
        <TranscriptSection items={items} scroller={scrollRef} />
      </div>
    </div>
  );
}
