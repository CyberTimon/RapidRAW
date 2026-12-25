import { memo, useMemo, useState } from 'react';
import type { PointerEvent as ReactPointerEvent } from 'react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { Palette, Pencil, Trash2 } from 'lucide-react';
import { OPTION_SEPARATOR } from '../../../types/ui';
import { Marker, TimeRange } from '../../../types/video';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { editProject, setVideo } from '../../../store/useVideoStore';
import { selectedMarkerIds } from '../../../store/videoEditing';
import { removeMarkers, updateMarker } from '../../../utils/video/edit';
import { timeToX } from './layout';
import { useInlineEdit } from './gestures';

const MARKER_COLORS = [
  { id: 'yellow', value: '#facc15' },
  { id: 'red', value: '#ef4444' },
  { id: 'green', value: '#22c55e' },
  { id: 'blue', value: '#38bdf8' },
  { id: 'purple', value: '#a855f7' },
  { id: 'orange', value: '#f97316' },
] as const;

const markerColor = (marker: Marker) => marker.color ?? MARKER_COLORS[0].value;

const FLAG_SHAPE = 'polygon(0 0, 100% 0, 100% 65%, 50% 100%, 0 65%)';

export interface MarkerHandlers {
  markerDown(event: ReactPointerEvent, marker: Marker): void;
  rangeDown(event: ReactPointerEvent, edge: keyof TimeRange): void;
}

interface GuideProps {
  markers: Array<Marker>;
  range: TimeRange | null;
  selection: Array<string>;
  pps: number;
}

function RulerRange({ range, pps, handlers }: { range: TimeRange; pps: number; handlers: MarkerHandlers }) {
  const { t } = useTranslation();
  const handle = (edge: keyof TimeRange) => (
    <div
      className="absolute bottom-0 z-[15] w-2.5 h-3.5 -translate-x-1/2 flex justify-center cursor-ew-resize group/edge"
      style={{ left: timeToX(range[edge], pps) }}
      onPointerDown={(event) => handlers.rangeDown(event, edge)}
      data-tooltip={t(edge === 'start' ? 'video.timeline.dragIn' : 'video.timeline.dragOut')}
    >
      <div className="w-0.5 h-full bg-accent group-hover/edge:w-1 transition-all" />
    </div>
  );

  return (
    <>
      <div
        className="absolute bottom-0 h-2 bg-accent/35 pointer-events-none"
        style={{
          left: timeToX(range.start, pps),
          width: Math.max(2, timeToX(range.end, pps) - timeToX(range.start, pps)),
        }}
      />
      {handle('start')}
      {handle('end')}
    </>
  );
}

export const RulerMarkers = memo(function RulerMarkers({
  markers,
  range,
  selection,
  pps,
  handlers,
}: GuideProps & { handlers: MarkerHandlers }) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const [renaming, setRenaming] = useState<string | null>(null);
  const inlineEdit = useInlineEdit();
  const ordered = useMemo(() => [...markers].sort((a, b) => (a.id < b.id ? -1 : 1)), [markers]);

  const rename = (marker: Marker, label: string | null) => {
    setRenaming(null);
    if (label !== null && label.trim() !== marker.label)
      editProject((next) => updateMarker(next, marker.id, { label: label.trim() }));
  };

  const openMenu = (event: React.MouseEvent, marker: Marker) => {
    event.preventDefault();
    event.stopPropagation();
    if (!selection.includes(marker.id)) setVideo({ selection: [marker.id] });
    const targets = selectedMarkerIds();
    showContextMenu(event.clientX, event.clientY, [
      {
        icon: Pencil,
        label: t('video.markers.rename'),
        disabled: targets.length > 1,
        onClick: () => setRenaming(marker.id),
      },
      {
        icon: Palette,
        label: t('video.markers.color'),
        submenu: MARKER_COLORS.map((color) => ({
          label: t(`video.markers.colors.${color.id}`),
          color: color.value,
          onClick: () =>
            editProject((current) =>
              targets.reduce((next, id) => updateMarker(next, id, { color: color.value }), current),
            ),
        })),
      },
      { type: OPTION_SEPARATOR },
      {
        icon: Trash2,
        label: targets.length > 1 ? t('video.timeline.delete') : t('video.markers.delete'),
        isDestructive: true,
        onClick: () => editProject((next) => removeMarkers(next, targets)),
      },
    ]);
  };

  return (
    <>
      {range && <RulerRange range={range} pps={pps} handlers={handlers} />}
      {ordered.map((marker) => (
        <div
          key={marker.id}
          className="absolute top-0.5 z-10 flex items-start"
          style={{ left: timeToX(marker.time, pps) - 5 }}
        >
          {selection.includes(marker.id) && (
            <div
              className="absolute -left-0.5 -top-0.5 w-3.5 h-4 bg-text-primary pointer-events-none"
              style={{ clipPath: FLAG_SHAPE }}
            />
          )}
          <div
            className="relative w-2.5 h-3 shrink-0 cursor-pointer"
            style={{ backgroundColor: markerColor(marker), clipPath: FLAG_SHAPE }}
            onPointerDown={(event) => handlers.markerDown(event, marker)}
            onDoubleClick={(event) => {
              event.stopPropagation();
              setRenaming(marker.id);
            }}
            onContextMenu={(event) => openMenu(event, marker)}
            data-tooltip={marker.label || t('video.markers.marker')}
          />
          {renaming === marker.id ? (
            <input
              {...inlineEdit((label) => rename(marker, label))}
              defaultValue={marker.label}
              placeholder={t('video.markers.marker')}
              className="ml-1 w-32 h-4 px-1 rounded bg-bg-primary text-[10px] text-text-primary outline-hidden ring-1 ring-accent"
            />
          ) : (
            marker.label && (
              <span className="ml-1 max-w-32 truncate text-[10px] leading-3 text-text-primary pointer-events-none">
                {marker.label}
              </span>
            )
          )}
        </div>
      ))}
    </>
  );
});

export const LaneGuides = memo(function LaneGuides({ markers, range, selection, pps }: GuideProps) {
  return (
    <>
      {range && (
        <div
          className="absolute top-0 bottom-0 bg-accent/5 border-x border-accent/40 pointer-events-none"
          style={{
            left: timeToX(range.start, pps),
            width: Math.max(1, timeToX(range.end, pps) - timeToX(range.start, pps)),
          }}
        />
      )}
      {markers.map((marker) => (
        <div
          key={marker.id}
          className={clsx(
            'absolute top-0 bottom-0 w-px pointer-events-none',
            !selection.includes(marker.id) && 'opacity-50',
          )}
          style={{ left: timeToX(marker.time, pps), backgroundColor: markerColor(marker) }}
        />
      ))}
    </>
  );
});
