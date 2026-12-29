import { memo, useRef } from 'react';
import type { PointerEvent as ReactPointerEvent } from 'react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { Caption, Captions, FrameRate, Ticks, VideoProject } from '../../../types/video';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { editProject, getVideo, useVideoStore } from '../../../store/useVideoStore';
import { selectedMarkerIds } from '../../../store/videoEditing';
import { editCaptionText, pickCaption, selectedCaptionIds } from '../../../store/videoCaptions';
import {
  captionLimits,
  limitCaptionShift,
  shiftSelectedCaptions,
  withCaptionDuration,
  withCaptionStart,
} from '../../../utils/video/captions';
import { limitMarkerShift, minItemDuration, shiftMarkers } from '../../../utils/video/edit';
import { snapTicks } from '../../../utils/video/time';
import { alignHaptic } from '../../../utils/haptics';
import { spanBox } from './layout';
import { Preview, dragStarted, usePointerDrag } from './gestures';
import { nearest, snapTargets, snapTolerance } from './snapping';
import { captionOptions } from '../captionMenus';

type Mode = 'move' | 'start' | 'end';

interface Drag {
  id: string;
  ids: Array<string>;
  markers: Array<string>;
  mode: Mode;
  startX: number;
  grab: Ticks;
  moved: boolean;
  additive: boolean;
}

export default memo(function CaptionLane({
  captions,
  fps,
  pps,
  top,
  height,
  timeAt,
  onPreview,
}: {
  captions: Captions | null;
  fps: FrameRate;
  pps: number;
  top: number;
  height: number;
  timeAt(clientX: number): Ticks;
  onPreview(preview: Preview | null): void;
}) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const selection = useVideoStore((s) => s.selection);
  const drag = useRef<Drag | null>(null);
  const minimum = minItemDuration(fps);

  const dragged = (project: VideoProject, current: Drag, clientX: number): Preview => {
    const source = project.captions?.items ?? [];
    const caption = source.find((item) => item.id === current.id);
    if (!project.captions || !caption) return { project, snap: null };
    const targets = snapTargets(project, [...current.ids, ...current.markers]);
    const snap = (time: Ticks) => nearest(snapTicks(Math.max(0, time), fps), targets, snapTolerance(pps));
    const end = caption.start + caption.duration;
    let next: VideoProject;
    let edges: Array<Ticks>;
    if (current.mode === 'move') {
      const raw = snap(timeAt(clientX) - current.grab);
      const byEnd = snap(raw + caption.duration) - caption.duration;
      const wanted = (raw !== byEnd ? byEnd : raw) - caption.start;
      const delta = limitCaptionShift(project, current.ids, limitMarkerShift(project, current.markers, wanted));
      next = shiftMarkers(shiftSelectedCaptions(project, current.ids, delta), current.markers, delta);
      edges = [caption.start + delta, end + delta];
    } else {
      const { earliest, latest } = captionLimits(source, current.id);
      const edited =
        current.mode === 'start'
          ? withCaptionStart(caption, Math.min(end - minimum, Math.max(earliest, snap(timeAt(clientX)))))
          : withCaptionDuration(
              caption,
              Math.max(caption.start + minimum, Math.min(latest, snap(timeAt(clientX)))) - caption.start,
            );
      const items = source.map((item) => (item.id === current.id ? edited : item));
      next = { ...project, captions: { ...project.captions, items } };
      edges = [current.mode === 'start' ? edited.start : edited.start + edited.duration];
    }
    const aligned = (time: Ticks) => targets.includes(time) && time;
    alignHaptic(current, ...edges.map(aligned));
    return { project: next, snap: edges.find((time) => targets.includes(time)) ?? null };
  };

  const finish = () => {
    drag.current = null;
    onPreview(null);
  };

  const startDrag = usePointerDrag({
    move: (event) => {
      const current = drag.current;
      const { project } = getVideo();
      if (!current || !project || !dragStarted(current, event.clientX)) return;
      onPreview(dragged(project, current, event.clientX));
    },
    end: (event) => {
      const current = drag.current;
      finish();
      if (!current) return;
      if (current.moved) {
        editProject((project) => dragged(project, current, event.clientX).project);
        return;
      }
      const caption = captions?.items.find((item) => item.id === current.id);
      if (caption) pickCaption(caption, current.additive ? 'toggle' : 'replace');
    },
    cancel: finish,
  });

  const begin = (event: ReactPointerEvent, caption: Caption, mode: Mode) => {
    event.stopPropagation();
    if (event.button !== 0) return;
    const selected = selectedCaptionIds();
    const additive = event.shiftKey || event.ctrlKey || event.metaKey;
    const carries = mode === 'move' && selected.includes(caption.id);
    drag.current = {
      id: caption.id,
      ids: carries ? selected : [caption.id],
      markers: carries ? selectedMarkerIds() : [],
      mode,
      startX: event.clientX,
      grab: timeAt(event.clientX) - caption.start,
      moved: false,
      additive,
    };
    startDrag(event);
  };

  const openMenu = (event: React.MouseEvent, caption: Caption) => {
    event.preventDefault();
    event.stopPropagation();
    showContextMenu(event.clientX, event.clientY, captionOptions(t, caption));
  };

  return (
    <div
      className={clsx('absolute left-0 right-0 rounded-md bg-bg-primary/30', !captions?.enabled && 'opacity-40')}
      style={{ top, height }}
      data-lane
    >
      {captions?.items.map((caption) => {
        const box = spanBox(caption.start, caption.start + caption.duration, pps);
        const isSelected = selection.includes(caption.id);
        return (
          <div
            key={caption.id}
            className={clsx(
              'group absolute top-0 bottom-0 rounded-md bg-amber-500/30 cursor-grab active:cursor-grabbing select-none',
              isSelected ? 'ring-2 ring-accent z-10' : 'ring-1 ring-black/30 hover:ring-text-secondary/60',
            )}
            style={{ left: box.left, width: Math.max(4, box.width) }}
            onPointerDown={(event) => begin(event, caption, 'move')}
            onDoubleClick={(event) => {
              event.stopPropagation();
              editCaptionText(caption);
            }}
            onContextMenu={(event) => openMenu(event, caption)}
            data-tooltip={caption.text}
          >
            <span className="absolute inset-0 px-1.5 flex items-center text-[10px] leading-tight text-text-primary truncate pointer-events-none">
              {caption.text.replace(/\n/g, ' ')}
            </span>
            {(['start', 'end'] as const).map((edge) => (
              <div
                key={edge}
                className={clsx(
                  'absolute top-0 bottom-0 w-2 z-20 cursor-ew-resize opacity-0 group-hover:opacity-100 flex items-center justify-center',
                  edge === 'start' ? 'left-0' : 'right-0',
                )}
                onPointerDown={(event) => begin(event, caption, edge)}
              >
                <div className="w-1 h-1/2 rounded-full bg-white/80 shadow" />
              </div>
            ))}
          </div>
        );
      })}
    </div>
  );
});
