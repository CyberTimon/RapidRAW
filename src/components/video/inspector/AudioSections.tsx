import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { Rows2, Unlink } from 'lucide-react';
import SegmentedControl from '../../ui/SegmentedControl';
import Slider from '../../ui/Slider';
import Switch from '../../ui/Switch';
import Text from '../../ui/Text';
import { TextColors, TextVariants } from '../../../types/typography';
import { Animated, AudioItem, ClipItem, MediaInfo } from '../../../types/video';
import { editProject } from '../../../store/useVideoStore';
import { editAudio } from '../../../store/videoPlayback';
import {
  DEFAULT_DUCK_DB,
  DEFAULT_DUCK_FADE,
  MAX_DUCK_DB,
  MAX_DUCK_FADE,
  MIN_DUCK_DB,
  MIN_DUCK_FADE,
} from '../../../store/videoDucking';
import { detachAudio, splitChannels } from '../../../utils/video/edit';
import { animated, easeAt, isAnimated, setEaseAt, toggleKeysAt, valueAt } from '../../../utils/video/animation';
import {
  EQ_KEYS,
  GAIN_DB,
  STEREO_CHANNELS,
  SoundKey,
  VOLUME_SLIDER,
  canSplitChannels,
  compressorOf,
  formatDb,
  soundChannel,
  soundLevelsAt,
  soundValue,
  withSoundValue,
} from '../../../utils/video/sound';
import EqualizerGraph from '../audio/EqualizerGraph';
import DynamicsGraph from '../audio/DynamicsGraph';
import OutputAnalysis from '../audio/OutputAnalysis';
import { KeyframesRow } from '../TrackControls';
import {
  ActionButton,
  AnimatedEdit,
  AnimatedSlider,
  FieldRow,
  InspectorSection,
  PERCENT,
  editItem,
  fieldMenu,
  useAnimatedKeys,
  useShownTime,
} from './InspectorControls';

type Audible = ClipItem | AudioItem;
type ChannelMode = 'stereo' | 'left' | 'right';

const CHANNEL_MODES: Array<{ id: ChannelMode; channel?: number }> = [
  { id: 'stereo' },
  { id: 'left', channel: 0 },
  { id: 'right', channel: 1 },
];

const editSound = (id: string, key: SoundKey, update: (value: Animated) => Animated, merge: boolean) =>
  editItem<Audible>(
    id,
    merge ? soundChannel(key) : null,
    (current) => withSoundValue(current, key, update(soundValue(current, key))),
    editAudio,
  );

function VolumeSection({ item, info, canDetach }: { item: Audible; info?: MediaInfo; canDetach: boolean }) {
  const { t } = useTranslation();
  const canSplit = canSplitChannels(item, info);
  const detachBlocked = canDetach && item.muted;
  const editVolume: AnimatedEdit = (update, merge) =>
    editItem<Audible>(
      item.id,
      merge ? 'volume' : null,
      (current) => ({ ...current, volume: update(current.volume) }),
      editAudio,
    );
  const menu =
    item.type === 'audio'
      ? fieldMenu(
          'audio',
          item,
          { volume: animated(1), muted: false, duck: null, duckFade: undefined, channel: undefined },
          editAudio,
        )
      : fieldMenu('audio', item, { volume: animated(1), muted: false, channel: undefined }, editAudio);

  return (
    <InspectorSection id="audio" title={t('video.inspector.audio')} menu={menu}>
      <div className="mb-3">
        <OutputAnalysis item={item.id} />
      </div>
      <AnimatedSlider
        start={item.start}
        duration={item.duration}
        label={t('video.inspector.volume')}
        value={item.volume}
        {...VOLUME_SLIDER}
        unit={GAIN_DB}
        disabled={item.muted}
        onEdit={editVolume}
      />
      <Switch
        className="mb-3"
        label={t('video.inspector.mute')}
        checked={item.muted}
        onChange={(muted: boolean) => editItem<Audible>(item.id, null, { muted }, editAudio)}
      />
      {info?.audioChannels === STEREO_CHANNELS && (
        <FieldRow label={t('video.inspector.channels')}>
          <SegmentedControl<ChannelMode>
            className="w-full"
            options={CHANNEL_MODES.map(({ id }) => ({ id, label: t(`video.inspector.channelModes.${id}`) }))}
            value={CHANNEL_MODES.find(({ channel }) => channel === item.channel)?.id ?? null}
            disabled={item.muted}
            onChange={(mode) =>
              editItem<Audible>(
                item.id,
                null,
                { channel: CHANNEL_MODES.find(({ id }) => id === mode)?.channel },
                editAudio,
              )
            }
          />
        </FieldRow>
      )}
      {item.type === 'audio' && (
        <>
          <Switch
            className="mb-3"
            label={t('video.inspector.duck')}
            checked={item.duck != null}
            disabled={item.muted}
            onChange={(on: boolean) =>
              editItem<AudioItem>(item.id, null, { duck: on ? -DEFAULT_DUCK_DB : null }, editAudio)
            }
          />
          {item.duck != null && (
            <>
              <Slider
                label={t('video.inspector.duckAmount')}
                min={MIN_DUCK_DB}
                max={MAX_DUCK_DB}
                step={1}
                value={-item.duck}
                defaultValue={DEFAULT_DUCK_DB}
                suffix=" dB"
                fillOrigin="min"
                disabled={item.muted}
                onChange={(event) => {
                  const value = Number(event.target.value);
                  if (Number.isFinite(value)) editItem<AudioItem>(item.id, 'duck', { duck: -value }, editAudio);
                }}
              />
              <Slider
                label={t('video.inspector.duckFade')}
                min={MIN_DUCK_FADE}
                max={MAX_DUCK_FADE}
                step={0.01}
                value={item.duckFade ?? DEFAULT_DUCK_FADE}
                defaultValue={DEFAULT_DUCK_FADE}
                suffix=" s"
                fillOrigin="min"
                disabled={item.muted}
                onChange={(event) => {
                  const value = Number(event.target.value);
                  if (Number.isFinite(value)) editItem<AudioItem>(item.id, 'duckFade', { duckFade: value }, editAudio);
                }}
              />
            </>
          )}
        </>
      )}
      {(canDetach || canSplit) && (
        <div
          className={clsx('grid gap-2', canDetach && canSplit && 'grid-cols-2', detachBlocked && 'cursor-not-allowed')}
          data-tooltip={detachBlocked ? t('video.inspector.detachMuted') : undefined}
        >
          {canDetach && (
            <ActionButton
              icon={Unlink}
              label={t('video.inspector.detachAudio')}
              disabled={item.muted}
              className="disabled:pointer-events-none"
              onClick={() => editProject((project) => detachAudio(project, item.id))}
            />
          )}
          {canSplit && (
            <ActionButton
              icon={Rows2}
              label={t('video.inspector.splitChannels')}
              disabled={detachBlocked}
              className="disabled:pointer-events-none"
              onClick={() => editProject((project) => splitChannels(project, item.id))}
            />
          )}
        </div>
      )}
    </InspectorSection>
  );
}

function EqualizerSection({ item }: { item: Audible }) {
  const { t } = useTranslation();
  const keys = useAnimatedKeys(
    EQ_KEYS.map((key) => soundValue(item, key)),
    item.start,
    item.duration,
  );
  const time = useShownTime(item.start, item.duration, keys.animated);
  const editKeys = (update: (values: Array<Animated>) => Array<Animated>) =>
    editItem<Audible>(
      item.id,
      null,
      (current) => {
        const values = update(EQ_KEYS.map((key) => soundValue(current, key)));
        return EQ_KEYS.reduce((next, key, index) => withSoundValue(next, key, values[index]), current);
      },
      editAudio,
    );
  const toggle = () => {
    const now = keys.now();
    editKeys((values) => toggleKeysAt(values, now, keys.tolerance));
  };

  return (
    <InspectorSection
      id="equalizer"
      title={t('video.audio.equalizer')}
      menu={fieldMenu('equalizer', item, { eq: null, lowCut: undefined, highCut: undefined }, editAudio)}
    >
      <EqualizerGraph
        levels={soundLevelsAt(item, time)}
        item={item.id}
        disabled={item.muted}
        onChange={(key, value, merge) => editSound(item.id, key, keys.setTo(value), merge)}
      />
      <KeyframesRow
        label={t('video.keyframes.equalizer')}
        animated={keys.animated}
        onKey={keys.onKey}
        onPrevious={keys.onPrevious}
        onNext={keys.onNext}
        onToggle={toggle}
        ease={{
          current: () =>
            EQ_KEYS.map((key) => easeAt(soundValue(item, key), keys.now(), keys.tolerance)).find(Boolean) ?? null,
          apply: (preset) => {
            const now = keys.now();
            editKeys((values) => values.map((value) => setEaseAt(value, now, keys.tolerance, preset)));
          },
        }}
      />
    </InspectorSection>
  );
}

function EnhanceSection({ item }: { item: Audible }) {
  const { t } = useTranslation();
  const compressValue = soundValue(item, 'compress');
  const time = useShownTime(item.start, item.duration, isAnimated(compressValue));
  const compress = valueAt(compressValue, time);
  const compressor = compressorOf(compress);
  const amount = {
    start: item.start,
    duration: item.duration,
    min: 0,
    max: 100,
    step: 1,
    defaultValue: 0,
    unit: PERCENT,
    suffix: '%',
    fillOrigin: 'min' as const,
    disabled: item.muted,
  };

  return (
    <InspectorSection
      id="enhance"
      title={t('video.audio.enhance')}
      menu={fieldMenu('enhance', item, { compress: undefined, denoise: undefined }, editAudio)}
    >
      <div className="flex items-start gap-3 mb-1">
        <DynamicsGraph amount={compress} />
        <div className="min-w-0 flex-1">
          <AnimatedSlider
            {...amount}
            label={t('video.inspector.compress')}
            value={compressValue}
            onEdit={(update, merge) => editSound(item.id, 'compress', update, merge)}
          />
          {compress > 0 && (
            <Text variant={TextVariants.small} color={TextColors.secondary}>
              {t('video.audio.compressorInfo', {
                threshold: formatDb(compressor.threshold),
                ratio: compressor.ratio.toFixed(1),
              })}
            </Text>
          )}
        </div>
      </div>
      <AnimatedSlider
        {...amount}
        label={t('video.inspector.denoise')}
        value={soundValue(item, 'denoise')}
        onEdit={(update, merge) => editSound(item.id, 'denoise', update, merge)}
      />
    </InspectorSection>
  );
}

export default function AudioSections({
  item,
  info,
  canDetach,
}: {
  item: Audible;
  info?: MediaInfo;
  canDetach: boolean;
}) {
  return (
    <>
      <VolumeSection item={item} info={info} canDetach={canDetach} />
      <EqualizerSection item={item} />
      <EnhanceSection item={item} />
    </>
  );
}
