import {
  Caption,
  ClipItem,
  FrameRate,
  TICKS_PER_SECOND,
  Ticks,
  TimelineItem,
  TranscriptWord,
  VideoProject,
} from '../../types/video';
import { limitCaptionShift, shiftSelectedCaptions } from './captions';
import { shiftMarkers } from './edit';
import { isRamped, itemEnd, localForSource, locateItem, sourceOffset, sourceOffsets } from './model';
import { fromFrame, toFrame } from './time';

interface Footage {
  clip: string;
  media: string;
  source: Ticks;
  local: Ticks;
  still: boolean;
}

interface Placement {
  clips: Map<string, ClipItem>;
  byMedia: Map<string, Array<ClipItem>>;
  nested: Array<{ holder: ClipItem; clips: Array<ClipItem> }>;
  previous: Map<string, ClipItem>;
}

const isClip = (item: TimelineItem): item is ClipItem => item.type === 'clip';

const clipAt = (items: Array<TimelineItem>, time: Ticks): ClipItem | null => {
  let low = 0;
  let high = items.length - 1;
  let found = -1;
  while (low <= high) {
    const middle = (low + high) >> 1;
    if (items[middle].start <= time) {
      found = middle;
      low = middle + 1;
    } else {
      high = middle - 1;
    }
  }
  const item = found >= 0 ? items[found] : null;
  return item && isClip(item) && time < itemEnd(item) ? item : null;
};

const rampTable = (clip: ClipItem, fps: FrameRate) => {
  const locals = Array.from({ length: toFrame(clip.duration, fps) + 2 }, (_, frame) => fromFrame(frame, fps));
  return sourceOffsets(clip, locals, fps).map(Math.abs);
};

const timing = (fps: FrameRate) => {
  const frameLength = (TICKS_PER_SECOND * fps.den) / Math.max(1, fps.num);
  const tables = new Map<ClipItem, Array<number>>();
  const table = (clip: ClipItem) => {
    let known = tables.get(clip);
    if (!known) {
      known = rampTable(clip, fps);
      tables.set(clip, known);
    }
    return known;
  };
  const offsetAt = (clip: ClipItem, local: number) => {
    if (!isRamped(clip)) return sourceOffset(clip, local, fps);
    const offsets = table(clip);
    const position = Math.max(0, local) / frameLength;
    const frame = Math.min(offsets.length - 2, Math.floor(position));
    const along = Math.min(1, position - frame);
    return (clip.reverse ? -1 : 1) * (offsets[frame] + (offsets[frame + 1] - offsets[frame]) * along);
  };
  const localAt = (clip: ClipItem, offset: number) => {
    if (!isRamped(clip)) return localForSource(clip, offset, fps);
    const offsets = table(clip);
    const target = (clip.reverse ? -1 : 1) * offset;
    if (target < 0 || target > offsets[offsets.length - 1]) return Number.NaN;
    let low = 0;
    let high = offsets.length - 2;
    while (low < high) {
      const middle = (low + high + 1) >> 1;
      if (offsets[middle] <= target) low = middle;
      else high = middle - 1;
    }
    const span = offsets[low + 1] - offsets[low];
    return (low + (span > 0 ? (target - offsets[low]) / span : 0)) * frameLength;
  };
  return { offsetAt, localAt };
};

type Timing = ReturnType<typeof timing>;

const footageAt = (clip: ClipItem, time: Ticks, { offsetAt }: Timing): Footage => ({
  clip: clip.id,
  media: clip.media,
  source: clip.sourceIn + offsetAt(clip, time - clip.start),
  local: time - clip.start,
  still: !!clip.freeze,
});

const anchorAt = (project: VideoProject, time: Ticks, clock: Timing): Array<Footage> | null => {
  const clip = clipAt(project.videoTracks[0]?.items ?? [], time);
  if (!clip) return null;
  const outer = footageAt(clip, time, clock);
  const sequence = clip.freeze ? null : project.sequences?.[clip.media];
  const inner = sequence ? clipAt(sequence.videoTracks[0]?.items ?? [], outer.source) : null;
  return inner ? [outer, footageAt(inner, outer.source, clock)] : [outer];
};

const topClips = (project: VideoProject) => project.videoTracks.flatMap((track) => track.items.filter(isClip));

const placementOf = (before: VideoProject, after: VideoProject): Placement => {
  const clips = new Map<string, ClipItem>();
  const byMedia = new Map<string, Array<ClipItem>>();
  const nested: Placement['nested'] = [];
  topClips(after).forEach((clip) => {
    clips.set(clip.id, clip);
    const sameMedia = byMedia.get(clip.media);
    if (sameMedia) sameMedia.push(clip);
    else byMedia.set(clip.media, [clip]);
    const sequence = clip.freeze ? null : after.sequences?.[clip.media];
    if (sequence)
      nested.push({ holder: clip, clips: sequence.videoTracks.flatMap((inner) => inner.items.filter(isClip)) });
  });
  return { clips, byMedia, nested, previous: new Map(topClips(before).map((clip) => [clip.id, clip])) };
};

const timeIn = (clip: ClipItem, footage: Footage, { localAt }: Timing): Ticks | null => {
  const local = footage.still || clip.freeze ? footage.local : localAt(clip, footage.source - clip.sourceIn);
  return Number.isFinite(local) && local >= 0 && local < clip.duration ? clip.start + local : null;
};

const isContinuation = (clip: ClipItem, footage: Footage, placement: Placement, clock: Timing) => {
  if (clip.id === footage.clip) return true;
  if (clip.media !== footage.media) return false;
  const earlier = placement.previous.get(clip.id);
  return !earlier || timeIn(earlier, footage, clock) === null;
};

const nearest = (times: Array<Ticks>, near: Ticks) =>
  times.length === 0
    ? null
    : times.reduce((best, time) => (Math.abs(time - near) < Math.abs(best - near) ? time : best));

const sameFootage = (clips: Array<ClipItem>, footage: Footage, placement: Placement, clock: Timing) =>
  clips.flatMap((clip) => {
    if (!isContinuation(clip, footage, placement, clock)) return [];
    const time = timeIn(clip, footage, clock);
    return time === null ? [] : [time];
  });

const place = (placement: Placement, footage: Footage, near: Ticks, clock: Timing): Ticks | null => {
  const own = placement.clips.get(footage.clip);
  const direct = own ? timeIn(own, footage, clock) : null;
  if (direct !== null) return direct;
  const inside = placement.nested.flatMap(({ holder, clips }) =>
    sameFootage(clips, footage, placement, clock).flatMap((time) => {
      const outer = timeIn(holder, { ...footage, source: time, still: false }, clock);
      return outer === null ? [] : [outer];
    }),
  );
  return nearest(
    [...sameFootage(placement.byMedia.get(footage.media) ?? [], footage, placement, clock), ...inside],
    near,
  );
};

const resolve = (anchor: Array<Footage>, near: Ticks, placement: Placement, clock: Timing) => {
  for (const footage of anchor) {
    const time = place(placement, footage, near, clock);
    if (time !== null) return Math.round(time);
  }
  return null;
};

const followedOffsets = (caption: Caption, start: Ticks, duration: Ticks, placeAt: (time: Ticks) => Ticks | null) => {
  if (!caption.words) return undefined;
  const scaled = caption.words.map((offset) => Math.round((offset * duration) / caption.duration));
  const mapped = caption.words.map((offset, index) => {
    const time = placeAt(caption.start + offset);
    return time === null ? scaled[index] : time - start;
  });
  const isOrdered = mapped.every((offset, index) => index === 0 || offset >= mapped[index - 1]);
  return (isOrdered ? mapped : scaled).map((offset) => Math.min(duration - 1, Math.max(0, offset)));
};

const followed = (caption: Caption, before: VideoProject, placement: Placement, clock: Timing): Caption | null => {
  const middle = caption.start + Math.floor(caption.duration / 2);
  const anchor = anchorAt(before, middle, clock);
  if (!anchor) return caption;
  const center = resolve(anchor, middle, placement, clock);
  if (center === null) return null;
  const placeAt = (time: Ticks) => {
    const timeAnchor = anchorAt(before, time, clock);
    return timeAnchor && timeAnchor[0].clip === anchor[0].clip ? resolve(timeAnchor, time, placement, clock) : null;
  };
  const first = placeAt(caption.start);
  const last = placeAt(caption.start + caption.duration - 1);
  const isSpan = first !== null && last !== null && Math.min(first, last) <= center && center <= Math.max(first, last);
  const shifted = isSpan ? Math.min(first, last) : caption.start + center - middle;
  const end = isSpan ? Math.max(first, last) + 1 : shifted + caption.duration;
  const start = Math.max(0, shifted);
  const duration = end - start;
  if (duration <= 0) return null;
  if (start === caption.start && duration === caption.duration) return caption;
  return { ...caption, start, duration, words: followedOffsets(caption, start, duration, placeAt) };
};

const trimOverlaps = (items: Array<Caption>) => {
  const sorted = [...items].sort((a, b) => a.start - b.start);
  const kept: Array<Caption> = [];
  for (const caption of sorted) {
    const previous = kept.at(-1);
    if (previous && previous.start + previous.duration > caption.start) {
      const duration = caption.start - previous.start;
      if (duration <= 0) kept.pop();
      else
        kept[kept.length - 1] = {
          ...previous,
          duration,
          words: previous.words?.map((offset) => Math.min(duration - 1, offset)),
        };
    }
    kept.push(caption);
  }
  return kept;
};

const followedWords = (
  transcript: Array<TranscriptWord>,
  before: VideoProject,
  placement: Placement,
  clock: Timing,
) => {
  let changed = false;
  const words = transcript.flatMap((word) => {
    const anchor = anchorAt(before, word.start, clock);
    if (!anchor) return [word];
    const start = resolve(anchor, word.start, placement, clock);
    if (start === null) {
      changed = true;
      return [];
    }
    if (start === word.start) return [word];
    changed = true;
    return [{ ...word, start, end: start + (word.end - word.start) }];
  });
  return changed ? words.sort((a, b) => a.start - b.start) : transcript;
};

const isFollowing = (before: VideoProject, after: VideoProject) =>
  !!after.captions &&
  after.captions.follow !== false &&
  !!before.captions &&
  after !== before &&
  (before.open ?? []).join('/') === (after.open ?? []).join('/') &&
  (before.videoTracks[0] !== after.videoTracks[0] || before.sequences !== after.sequences);

const captionsFollowing = (before: VideoProject, after: VideoProject): Set<string> => {
  if (!isFollowing(before, after)) return new Set();
  const clock = timing(after.settings.fps);
  const placement = placementOf(before, after);
  return new Set(
    before
      .captions!.items.filter((caption) => followed(caption, before, placement, clock) !== caption)
      .map(({ id }) => id),
  );
};

export const carrySelected = (
  before: VideoProject,
  after: VideoProject,
  ids: Array<string>,
  delta: Ticks,
): VideoProject => {
  const shifts = ids.flatMap((id) => {
    const was = locateItem(before, id)?.item;
    const now = locateItem(after, id)?.item;
    return was && now ? [now.start - was.start] : [];
  });
  const following = captionsFollowing(before, after);
  const free = ids.filter((id) => !following.has(id));
  const applied =
    shifts.length === 0 ? limitCaptionShift(after, free, delta) : (shifts.find((shift) => shift !== 0) ?? 0);
  return shiftMarkers(shiftSelectedCaptions(after, free, applied), ids, applied);
};

export const followFootage = (before: VideoProject, after: VideoProject, withTranscript = true): VideoProject => {
  if (!isFollowing(before, after)) return after;
  const captions = after.captions!;
  const previous = before.captions!;
  const clock = timing(after.settings.fps);
  const placement = placementOf(before, after);
  const untouched = new Set(previous.items);
  let changed = false;
  const items = captions.items.flatMap((caption) => {
    if (!untouched.has(caption)) return [caption];
    const next = followed(caption, before, placement, clock);
    if (next !== caption) changed = true;
    return next ? [next] : [];
  });
  const transcript =
    withTranscript && captions.transcript && captions.transcript === previous.transcript
      ? followedWords(captions.transcript, before, placement, clock)
      : captions.transcript;
  if (!changed && transcript === captions.transcript) return after;
  return { ...after, captions: { ...captions, items: changed ? trimOverlaps(items) : items, transcript } };
};
