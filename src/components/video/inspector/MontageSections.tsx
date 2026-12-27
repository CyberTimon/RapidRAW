import { useMemo } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { useTranslation } from 'react-i18next';
import {
  ArrowLeft,
  ArrowRight,
  Ban,
  Columns2,
  Expand,
  Focus,
  Grid2x2,
  Loader2,
  MoveUp,
  Orbit,
  PictureInPicture2,
  RotateCcw,
  RotateCw,
  Rows2,
  Scissors,
  Shrink,
  Shuffle,
  Spline,
  Square,
  ZoomIn,
  ZoomOut,
  type LucideIcon,
} from 'lucide-react';
import clsx from 'clsx';
import SegmentedControl from '../../ui/SegmentedControl';
import Slider from '../../ui/Slider';
import Switch from '../../ui/Switch';
import Text from '../../ui/Text';
import { TextVariants } from '../../../types/typography';
import { CameraPath, ClipItem, Ease, Ticks, VideoProject } from '../../../types/video';
import { getVideo, setPlayhead, useVideoStore } from '../../../store/useVideoStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { beatPathOf, useVideoBeats } from '../../../store/videoBeats';
import { useVideoJobs } from '../../../store/videoJobs';
import {
  arrangeSelection,
  beatSources,
  cameraOf,
  cameraSelection,
  cutSelectionToBeats,
  kenBurnsMoveOf,
  kenBurnsSelection,
  randomCameraSelection,
  stillsIn,
} from '../../../store/videoMontage';
import { cameraSpan } from '../../../utils/video/edit';
import { Arrangement, arrangementOf, canArrange } from '../../../utils/video/layouts';
import { mediaOf } from '../../../utils/video/model';
import {
  BEAT_STEPS,
  CAMERA_MOVES,
  CameraMove,
  KenBurnsMove,
  cameraMoveOf,
  cameraPath,
  keepSpan,
} from '../../../utils/video/montage';
import { frameTicks } from '../../../utils/video/time';
import { JobProgress } from '../TrackControls';
import CameraPathPad from './CameraPathPad';
import { ActionButton, InspectorSection, clipboardMenu } from './InspectorControls';
import { CameraLogSection } from './ItemSections';

const KEN_BURNS_ICONS: Array<{ id: KenBurnsMove; icon: LucideIcon }> = [
  { id: 'none', icon: Ban },
  { id: 'zoomIn', icon: ZoomIn },
  { id: 'zoomOut', icon: ZoomOut },
  { id: 'panLeft', icon: ArrowLeft },
  { id: 'panRight', icon: ArrowRight },
];

const CAMERA_ICONS: Record<CameraMove, LucideIcon> = {
  pushIn: Expand,
  pullOut: Shrink,
  orbitLeft: RotateCcw,
  orbitRight: RotateCw,
  rise: MoveUp,
  swoop: Spline,
  vertigo: Focus,
  float: Orbit,
};

const CAMERA_EASES: Array<Ease> = ['linear', 'ease'];

const CAMERA_SLIDERS = {
  push: 'video.montage.camera.push',
  zoom: 'video.montage.camera.zoom',
  depth: 'video.montage.camera.parallax',
  focus: 'video.montage.camera.pivot',
} as const;

const LAYOUT_ICONS: Array<{ id: Arrangement; icon: LucideIcon }> = [
  { id: 'fullFrame', icon: Square },
  { id: 'sideBySide', icon: Columns2 },
  { id: 'stack', icon: Rows2 },
  { id: 'grid', icon: Grid2x2 },
  { id: 'pictureInPicture', icon: PictureInPicture2 },
];

export function KenBurnsSection() {
  const { t } = useTranslation();
  const { project, selection, media } = useVideoStore(
    useShallow((state) => ({ project: state.project, selection: state.selection, media: state.media })),
  );
  const stills = useMemo(() => (project ? stillsIn(project, selection, media) : []), [project, selection, media]);
  const current = kenBurnsMoveOf(stills);
  const camera = cameraOf(stills);
  const isAiFree = useSettingsStore((s) => s.appSettings?.aiProvider === 'ai-free');
  const showsCamera = !isAiFree || !!camera;
  return (
    <InspectorSection
      id="kenBurns"
      title={t('video.montage.kenBurns')}
      menu={
        showsCamera
          ? clipboardMenu<CameraPath | null>(
              'kenBurnsCamera',
              () => camera,
              (value) => cameraSelection((existing) => keepSpan(value, existing)),
              () => cameraSelection(() => null),
            )
          : undefined
      }
    >
      {showsCamera && (
        <Switch
          label={t('video.montage.camera.title')}
          checked={!!camera}
          onChange={(on) => cameraSelection((existing) => (on ? (existing ?? cameraPath('pushIn', null)) : null))}
          className="mb-3"
        />
      )}
      {project && camera ? (
        <CameraControls project={project} stills={stills} camera={camera} />
      ) : (
        <SegmentedControl<KenBurnsMove>
          iconOnly
          options={KEN_BURNS_ICONS.map(({ id, icon }) => ({
            id,
            icon,
            label: t(`video.montage.kenBurnsOptions.${id}`),
          }))}
          value={current}
          onChange={kenBurnsSelection}
        />
      )}
      {!camera && current === null && stills.length > 1 && (
        <Text variant={TextVariants.small} className="block mt-1.5 px-0.5">
          {t('video.montage.mixed')}
        </Text>
      )}
      {stills.length > 1 && (
        <ActionButton
          icon={Shuffle}
          label={t('video.montage.kenBurnsOptions.random')}
          className="mt-2"
          onClick={() => (camera ? randomCameraSelection() : kenBurnsSelection('random'))}
        />
      )}
    </InspectorSection>
  );
}

function CameraControls({
  project,
  stills,
  camera,
}: {
  project: VideoProject;
  stills: Array<ClipItem>;
  camera: CameraPath;
}) {
  const { t } = useTranslation();
  const paths = stills.flatMap((item) => mediaOf(project, item.media)?.path ?? []);
  const analysis = useVideoJobs((state) =>
    state.jobs.findLast((job) => job.kind === 'scene' && paths.some((path) => job.group && path.startsWith(job.group))),
  );
  const key = `camera:${stills.map((item) => item.id).join(',')}`;
  const edit = (patch: Partial<CameraPath>, field: string) =>
    cameraSelection((existing) => keepSpan({ ...(existing ?? camera), ...patch }, existing), `${key}:${field}`);
  const stillAt = (playhead: Ticks) =>
    stills.find((item) => playhead >= item.start && playhead < item.start + item.duration);
  const slider = (field: keyof typeof CAMERA_SLIDERS, min: number, max: number, fallback: number) => (
    <Slider
      label={t(CAMERA_SLIDERS[field])}
      min={min}
      max={max}
      step={1}
      value={Math.round(camera[field] * 100)}
      defaultValue={fallback}
      fillOrigin={min === 0 ? 'min' : 'default'}
      suffix={field === 'zoom' ? '%' : undefined}
      onChange={(event) => {
        const value = Number(event.target.value);
        if (Number.isFinite(value)) edit({ [field]: value / 100 }, field);
      }}
    />
  );
  return (
    <div className="space-y-3">
      <SegmentedControl<CameraMove>
        iconOnly
        options={CAMERA_MOVES.map((id) => ({
          id,
          icon: CAMERA_ICONS[id],
          label: t(`video.montage.camera.moves.${id}`),
        }))}
        value={cameraMoveOf(camera)}
        onChange={(move) => cameraSelection((existing) => cameraPath(move, existing))}
      />
      <CameraPathPad
        path={camera}
        aspect={project.settings.width / Math.max(1, project.settings.height)}
        playhead={(playhead) => {
          const item = stillAt(playhead);
          if (!item) return null;
          const [from, to] = cameraSpan(item);
          return from + ((to - from) * (playhead - item.start)) / item.duration;
        }}
        seek={(time) => {
          const item = stillAt(getVideo().playhead) ?? stills[0];
          const [from, to] = cameraSpan(item);
          const local = Math.round((item.duration * (time - from)) / (to - from));
          const last = item.duration - frameTicks(project.settings.fps);
          setPlayhead(item.start + Math.min(Math.max(local, 0), last));
        }}
        onChange={(path) => edit(path, 'path')}
      />
      <div>
        {slider('push', -100, 100, 0)}
        {slider('zoom', -30, 50, 0)}
        {slider('depth', 0, 100, 60)}
        {slider('focus', 0, 100, 60)}
      </div>
      <SegmentedControl<Ease>
        options={CAMERA_EASES.map((id) => ({
          id,
          label: t(id === 'linear' ? 'video.keyframes.ease.linear' : 'video.keyframes.ease.easeInOut'),
        }))}
        value={camera.ease}
        onChange={(ease) => edit({ ease }, 'ease')}
      />
      {(analysis?.state === 'queued' || analysis?.state === 'running') && (
        <JobProgress
          label={t('video.motion.analyzing', { percent: Math.round(analysis.progress * 100) })}
          progress={analysis.progress}
        />
      )}
      {analysis?.state === 'failed' && (
        <Text variant={TextVariants.small} className="text-red-400!">
          {t('video.motion.analysisFailed')}
        </Text>
      )}
    </div>
  );
}

function BeatCutSection({ loading }: { loading: boolean }) {
  const { t } = useTranslation();
  return (
    <InspectorSection id="cutToBeat" title={t('video.montage.cutToBeat')}>
      <Text variant={TextVariants.label} className="block mb-2 select-none">
        {t('video.montage.beatsPerCut')}
      </Text>
      <div className="grid grid-cols-3 gap-2">
        {BEAT_STEPS.map((every) => (
          <ActionButton
            key={every}
            icon={loading ? Loader2 : Scissors}
            label={String(every)}
            tooltip={t('video.montage.everyBeat', { count: every })}
            disabled={loading}
            className={clsx(loading && '[&_svg]:animate-spin')}
            onClick={() => void cutSelectionToBeats(every)}
          />
        ))}
      </div>
    </InspectorSection>
  );
}

function ArrangeSection({ project, selection }: { project: VideoProject; selection: Array<string> }) {
  const { t } = useTranslation();
  const media = useVideoStore((state) => state.media);
  const current = useMemo(() => arrangementOf(project, selection, media), [project, selection, media]);
  return (
    <InspectorSection id="arrange" title={t('video.montage.arrange')}>
      <SegmentedControl<Arrangement>
        iconOnly
        options={LAYOUT_ICONS.map(({ id, icon }) => ({ id, icon, label: t(`video.montage.layouts.${id}`) }))}
        value={current}
        onChange={arrangeSelection}
      />
      {current === null && (
        <Text variant={TextVariants.small} className="block mt-1.5 px-0.5">
          {t('video.montage.customLayout')}
        </Text>
      )}
    </InspectorSection>
  );
}

export function SelectionInspector({ project, selection }: { project: VideoProject; selection: Array<string> }) {
  const media = useVideoStore((state) => state.media);
  const analyses = useVideoBeats();
  const stills = stillsIn(project, selection, media).length > 0;
  const sources = beatSources(project, selection);
  const loading = sources.some((item) => analyses[beatPathOf(project, item) ?? ''] === 'loading');
  const arrange = canArrange(project, selection);

  return (
    <>
      <CameraLogSection project={project} selection={selection} />
      {arrange && <ArrangeSection project={project} selection={selection} />}
      {sources.length > 0 && <BeatCutSection loading={loading} />}
      {stills && <KenBurnsSection />}
    </>
  );
}
