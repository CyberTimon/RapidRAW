import { v4 as uuidv4 } from 'uuid';
import {
  Caption,
  CaptionLength,
  CaptionStyle,
  Captions,
  FrameRate,
  Motion,
  Ticks,
  TitleItem,
  TranscriptWord,
  VideoProject,
} from '../../types/video';
import { identityTransform } from './model';
import { animated } from './animation';
import { frameTicks, pad, secondsToTicks, snapTicks, ticksToSeconds } from './time';
import { layoutTitle } from './titles';
import { detectLanguage, withoutFillers } from './fillers';

export const DEFAULT_CAPTION_STYLE: CaptionStyle = {
  size: 0.045,
  color: '#ffffff',
  bold: false,
  backdrop: true,
  y: 0.4,
};

export const DEFAULT_HIGHLIGHT_COLOR = '#ffd60a';
export const DEFAULT_CAPTION_LENGTH: CaptionLength = 'lines';
const CAPTION_WORD_SUFFIX = ':word';
const WORD_UNITS: Motion = { kind: 'words' };

export const SUBTITLE_EXTENSIONS = ['srt', 'vtt'];

export const emptyCaptions = (): Captions => ({ enabled: true, style: DEFAULT_CAPTION_STYLE, items: [] });

export const removeCaptions = (project: VideoProject, ids: Array<string>): VideoProject => {
  const drop = new Set(ids);
  return project.captions?.items.some((caption) => drop.has(caption.id))
    ? {
        ...project,
        captions: { ...project.captions, items: project.captions.items.filter((caption) => !drop.has(caption.id)) },
      }
    : project;
};

const TIME = /(?:(\d+):)?(\d{1,2}):(\d{2})[,.](\d{1,3})/;

const parseTime = (value: string) => {
  const match = TIME.exec(value.trim());
  if (!match) return null;
  const [, hours, minutes, seconds, millis] = match;
  return Number(hours ?? 0) * 3600 + Number(minutes) * 60 + Number(seconds) + Number(millis.padEnd(3, '0')) / 1000;
};

export const sortedCaptions = (items: Array<Caption>) => [...items].sort((a, b) => a.start - b.start);

const withoutOverlaps = (items: Array<Caption>) => {
  const kept: Array<Caption> = [];
  for (const caption of sortedCaptions(items)) {
    const previous = kept.at(-1);
    if (!previous || previous.start + previous.duration <= caption.start) {
      kept.push(caption);
    } else if (previous.start === caption.start) {
      kept[kept.length - 1] = {
        ...previous,
        duration: Math.max(previous.duration, caption.duration),
        text: `${previous.text}\n${caption.text}`,
      };
    } else {
      kept[kept.length - 1] = { ...previous, duration: caption.start - previous.start };
      kept.push(caption);
    }
  }
  return kept;
};

const overlaps = (a: Caption, b: Caption) => a.start < b.start + b.duration && b.start < a.start + a.duration;

export const appendCaptions = (items: Array<Caption>, added: Array<Caption>) => [
  ...items,
  ...added.filter((caption) => !items.some((item) => overlaps(item, caption))),
];

export const parseSubtitles = (text: string): Array<Caption> => {
  const blocks = text
    .replace(/\r/g, '')
    .replace(/^WEBVTT.*\n/, '')
    .split(/\n\s*\n/);
  const parsed = blocks.flatMap((block) => {
    const lines = block.split('\n').filter((line) => line.trim().length > 0);
    const timing = lines.findIndex((line) => line.includes('-->'));
    if (timing < 0) return [];
    const [from, to] = lines[timing].split('-->');
    const start = parseTime(from);
    const end = parseTime(to.split(' ').filter(Boolean)[0] ?? '');
    const content = lines
      .slice(timing + 1)
      .join('\n')
      .replace(/<[^>]+>/g, '')
      .trim();
    if (start === null || end === null || end <= start || !content) return [];
    return [{ id: uuidv4(), start: secondsToTicks(start), duration: secondsToTicks(end - start), text: content }];
  });
  return withoutOverlaps(parsed);
};

const formatTime = (ticks: number, separator: string) => {
  const totalMillis = Math.max(0, Math.round(ticksToSeconds(ticks) * 1000));
  const hours = Math.floor(totalMillis / 3600000);
  const minutes = Math.floor((totalMillis % 3600000) / 60000);
  const seconds = Math.floor((totalMillis % 60000) / 1000);
  return `${pad(hours)}:${pad(minutes)}:${pad(seconds)}${separator}${pad(totalMillis % 1000, 3)}`;
};

const cues = (captions: Array<Caption>, separator: string) =>
  sortedCaptions(captions).map(
    (caption) =>
      `${formatTime(caption.start, separator)} --> ${formatTime(caption.start + caption.duration, separator)}\n${caption.text}\n`,
  );

export const formatSrt = (captions: Array<Caption>) =>
  cues(captions, ',')
    .map((cue, index) => `${index + 1}\n${cue}`)
    .join('\n');

export const formatVtt = (captions: Array<Caption>) => `WEBVTT\n\n${cues(captions, '.').join('\n')}`;

const TITLE_SAFE_WIDTH = 0.9;

export const captionAsTitle = (caption: Caption, style: CaptionStyle, aspect?: number): TitleItem => ({
  id: caption.id,
  type: 'title',
  start: caption.start,
  duration: caption.duration,
  fadeIn: 0,
  fadeOut: 0,
  text: caption.text,
  ...(aspect && { wrapWidth: aspect * TITLE_SAFE_WIDTH }),
  font: style.font ?? null,
  size: style.size,
  color: style.color,
  bold: style.bold,
  italic: false,
  align: 'center',
  backdrop: style.backdrop,
  backdropOpacity: style.backdropOpacity,
  textCase: style.textCase,
  outline: style.outline,
  outlineColor: style.outlineColor,
  shadow: style.shadow,
  transform: { ...identityTransform(), y: animated(style.y) },
  blend: 'normal',
});

export const spokenWordTitle = (title: TitleItem, color: string, bold = false): TitleItem => ({
  ...title,
  id: `${title.id}${CAPTION_WORD_SUFFIX}`,
  color,
  embolden: bold,
  animIn: WORD_UNITS,
});

export const captionAt = (items: Array<Caption>, time: Ticks) =>
  items.find((caption) => time >= caption.start && time < caption.start + caption.duration) ?? null;

export const captionRoom = (items: Array<Caption>, time: Ticks) =>
  captionAt(items, time)
    ? 0
    : Math.min(Number.POSITIVE_INFINITY, ...items.filter((item) => item.start > time).map((item) => item.start - time));

export interface SpokenWord {
  start: number;
  end: number;
  text: string;
}

interface LengthRule {
  lines: number;
  maxChars: number;
  maxSeconds: number;
  minSeconds: number;
}

const LENGTH_RULES: Record<CaptionLength, LengthRule> = {
  lines: { lines: 2, maxChars: Number.POSITIVE_INFINITY, maxSeconds: 6, minSeconds: 0.8 },
  line: { lines: 1, maxChars: Number.POSITIVE_INFINITY, maxSeconds: 4, minSeconds: 0.8 },
  short: { lines: 1, maxChars: 16, maxSeconds: 2, minSeconds: 0.4 },
};

const MIN_LINE_CHARS = 14;
const MAX_LINE_CHARS = 42;
const SAFE_WIDTH = 0.86;
const WIDTH_SAMPLE = 'When everything looks good, we export the Video';
const WIDE_TEXT_MARGIN = 1.1;
const PAUSE_SECONDS = 0.6;
const LEAD_SECONDS = 0.05;
const LINGER_SECONDS = 0.4;
const CLAUSE_BONUS = 0.15;
const LINE_CLAUSE_BONUS = 0.25;
const SENTENCE_END = /[.!?…]["'”»)]*$/;
const CLAUSE_END = /[,;:–—]["'”»)]*$/;

export const captionLineLength = (width: number, height: number, style: CaptionStyle) => {
  const sample = layoutTitle(captionAsTitle({ id: '', start: 0, duration: 1, text: WIDTH_SAMPLE }, style), height);
  const charWidth = ((sample.width - sample.padX * 2) / WIDTH_SAMPLE.length) * WIDE_TEXT_MARGIN;
  const fitting = Math.floor((width * SAFE_WIDTH - sample.padX * 2) / Math.max(1, charWidth));
  return Math.min(MAX_LINE_CHARS, Math.max(MIN_LINE_CHARS, fitting));
};

const textLength = (words: Array<SpokenWord>) =>
  words.reduce((length, word) => length + word.text.length, Math.max(0, words.length - 1));

const splitPhrases = (words: Array<SpokenWord>) => {
  const phrases: Array<Array<SpokenWord>> = [];
  let current: Array<SpokenWord> = [];
  for (const word of words) {
    const last = current.at(-1);
    if (last && (word.start - last.end > PAUSE_SECONDS || SENTENCE_END.test(last.text))) {
      phrases.push(current);
      current = [];
    }
    current.push(word);
  }
  if (current.length > 0) phrases.push(current);
  return phrases;
};

const balancePhrase = (words: Array<SpokenWord>, capacity: number, maxSeconds: number) => {
  const clauseBonus = capacity * capacity * CLAUSE_BONUS;
  const cost = new Array<number>(words.length + 1).fill(Infinity);
  const from = new Array<number>(words.length + 1).fill(0);
  cost[0] = 0;
  for (let end = 1; end <= words.length; end++) {
    for (let begin = end - 1; begin >= 0; begin--) {
      const length = textLength(words.slice(begin, end));
      const isTooLong = length > capacity || words[end - 1].end - words[begin].start > maxSeconds;
      if (isTooLong && end - begin > 1) break;
      const slack = Math.max(0, capacity - length);
      const bonus = end < words.length && CLAUSE_END.test(words[end - 1].text) ? clauseBonus : 0;
      const total = cost[begin] + slack * slack - bonus;
      if (total < cost[end]) {
        cost[end] = total;
        from[end] = begin;
      }
    }
  }
  const pieces: Array<Array<SpokenWord>> = [];
  for (let end = words.length; end > 0; end = from[end]) pieces.unshift(words.slice(from[end], end));
  return pieces;
};

const layoutLines = (words: Array<SpokenWord>, lineLength: number) => {
  const text = words.map((word) => word.text).join(' ');
  if (text.length <= lineLength || words.length < 2) return text;
  let best = 1;
  let bestCost = Infinity;
  for (let split = 1; split < words.length; split++) {
    const cost =
      Math.max(textLength(words.slice(0, split)), textLength(words.slice(split))) -
      (CLAUSE_END.test(words[split - 1].text) ? lineLength * LINE_CLAUSE_BONUS : 0);
    if (cost < bestCost) {
      best = split;
      bestCost = cost;
    }
  }
  return `${words
    .slice(0, best)
    .map((word) => word.text)
    .join(' ')}
${words
  .slice(best)
  .map((word) => word.text)
  .join(' ')}`;
};

export interface CaptionOptions {
  length?: CaptionLength;
  keepFillers?: boolean;
}

const wordOffsets = (group: Array<SpokenWord>, start: Ticks, duration: Ticks) =>
  group.map((word) => Math.min(duration - 1, Math.max(0, secondsToTicks(word.start) - start)));

const buildCaptions = (
  words: Array<SpokenWord>,
  lineLength: number,
  fps: FrameRate,
  length: CaptionLength,
  bounds: { start: number; end: number },
): Array<Caption> => {
  const rule = LENGTH_RULES[length];
  const capacity = Math.min(lineLength, rule.maxChars);
  const groups = splitPhrases(words.filter((word) => word.text.length > 0)).flatMap((phrase) =>
    balancePhrase(phrase, capacity * rule.lines, rule.maxSeconds),
  );
  const captions: Array<Caption> = [];
  let previousEnd = bounds.start;
  groups.forEach((group, index) => {
    const next = groups[index + 1]?.[0].start ?? bounds.end + LEAD_SECONDS;
    const start = Math.max(previousEnd, group[0].start - LEAD_SECONDS);
    const spoken = Math.min(next - LEAD_SECONDS, group.at(-1)!.end + LINGER_SECONDS);
    const end = Math.max(spoken, Math.min(next - LEAD_SECONDS, start + rule.minSeconds), start + 0.1);
    const startTicks = snapTicks(secondsToTicks(start), fps);
    const endTicks = Math.max(startTicks + 1, snapTicks(secondsToTicks(end), fps));
    previousEnd = ticksToSeconds(endTicks);
    const duration = endTicks - startTicks;
    captions.push({
      id: uuidv4(),
      start: startTicks,
      duration,
      text: rule.lines > 1 ? layoutLines(group, capacity) : group.map((word) => word.text).join(' '),
      words: wordOffsets(group, startTicks, duration),
    });
  });
  return captions;
};

export const transcriptOf = (words: Array<SpokenWord>): Array<TranscriptWord> =>
  words
    .filter((word) => word.text.length > 0)
    .map((word) => ({ start: secondsToTicks(word.start), end: secondsToTicks(word.end), text: word.text }));

const spokenOf = (word: TranscriptWord): SpokenWord => ({
  text: word.text,
  start: ticksToSeconds(word.start),
  end: ticksToSeconds(word.end),
});

export const captionsFromWords = (
  transcript: Array<TranscriptWord>,
  lineLength: number,
  fps: FrameRate,
  { length = DEFAULT_CAPTION_LENGTH, keepFillers = false }: CaptionOptions = {},
): Array<Caption> =>
  buildCaptions((keepFillers ? transcript : withoutFillers(transcript)).map(spokenOf), lineLength, fps, length, {
    start: 0,
    end: Number.POSITIVE_INFINITY,
  });

const captionTokens = (caption: Caption) => caption.text.split(/\s+/).filter(Boolean);

const hasWordTimes = (caption: Caption) => (caption.words?.length ?? 0) > 0;

const timedTokens = (caption: Caption): Array<TranscriptWord> => {
  const tokens = captionTokens(caption);
  const exact = caption.words?.length === tokens.length;
  const end = caption.start + caption.duration;
  const starts = tokens.map(
    (_, index) =>
      caption.start + (exact ? caption.words![index] : Math.round((caption.duration * index) / tokens.length)),
  );
  return tokens.map((text, index) => ({
    text,
    start: starts[index],
    end:
      index + 1 < tokens.length
        ? Math.max(starts[index], starts[index + 1])
        : Math.max(starts[index], end - secondsToTicks(LINGER_SECONDS)),
  }));
};

const closestWord = (transcript: Array<TranscriptWord>, time: Ticks, tolerance: Ticks) => {
  let low = 0;
  let high = transcript.length - 1;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (transcript[middle].start < time) low = middle + 1;
    else high = middle;
  }
  const candidates = [low - 1, low].filter((index) => index >= 0 && index < transcript.length);
  const best = candidates.reduce(
    (closest, index) =>
      Math.abs(transcript[index].start - time) < Math.abs(transcript[closest].start - time) ? index : closest,
    candidates[0] ?? -1,
  );
  return best >= 0 && Math.abs(transcript[best].start - time) <= tolerance ? best : undefined;
};

const spokenAgain = (
  tokens: Array<TranscriptWord>,
  transcript: Array<TranscriptWord>,
  cleaned: Map<Ticks, string>,
  tolerance: Ticks,
) => {
  const present = new Set<number>();
  const restored = tokens.map((token) => {
    const index = closestWord(transcript, token.start, tolerance);
    if (index === undefined || present.has(index)) return token;
    present.add(index);
    const raw = transcript[index];
    return token.text === raw.text || token.text === cleaned.get(raw.start) ? raw : token;
  });
  const isFiller = (index: number) => !cleaned.has(transcript[index].start);
  const neighbour = (index: number, step: 1 | -1) => {
    let next = index + step;
    while (next >= 0 && next < transcript.length && isFiller(next)) next += step;
    return next;
  };
  const owner = (index: number) => {
    const before = neighbour(index, -1);
    const after = neighbour(index, 1);
    if (before < 0) return after;
    if (after >= transcript.length || !SENTENCE_END.test(transcript[before].text)) {
      const gapBefore = transcript[index].start - transcript[before].end;
      const gapAfter = after < transcript.length ? transcript[after].start - transcript[index].end : Infinity;
      return gapAfter < gapBefore ? after : before;
    }
    return after;
  };
  const fillers = transcript.filter((_, index) => isFiller(index) && !present.has(index) && present.has(owner(index)));
  return [...restored, ...fillers].sort((a, b) => a.start - b.start);
};

export const canRechunk = (items: Array<Caption>) => items.some(hasWordTimes);

export const rechunkCaptions = (
  captions: Captions,
  lineLength: number,
  fps: FrameRate,
  options: CaptionOptions,
): Array<Caption> => {
  const transcript = captions.transcript ?? [];
  const language = detectLanguage(transcript.length > 0 ? transcript : captions.items.flatMap(timedTokens));
  const cleaned = new Map(withoutFillers(transcript, language).map((word) => [word.start, word.text]));
  const result: Array<Caption> = [];
  let run: Array<Caption> = [];
  const flush = (upper: Ticks) => {
    if (run.length === 0) return;
    const tokens = run.flatMap(timedTokens);
    const spoken =
      transcript.length > 0 ? spokenAgain(tokens, transcript, cleaned, Math.floor(frameTicks(fps) / 2)) : tokens;
    const previous = result.at(-1);
    result.push(
      ...buildCaptions(
        (options.keepFillers ? spoken : withoutFillers(spoken, language)).map(spokenOf),
        lineLength,
        fps,
        options.length ?? DEFAULT_CAPTION_LENGTH,
        {
          start: previous ? ticksToSeconds(previous.start + previous.duration) : 0,
          end: ticksToSeconds(upper),
        },
      ),
    );
    run = [];
  };
  for (const caption of sortedCaptions(captions.items)) {
    if (hasWordTimes(caption)) {
      run.push(caption);
    } else {
      flush(caption.start);
      result.push(caption);
    }
  }
  flush(Number.POSITIVE_INFINITY);
  return result;
};

const shiftWords = (words: Array<Ticks> | undefined, delta: Ticks) =>
  words?.map((offset) => Math.max(0, offset - delta));

export const withCaptionDuration = (caption: Caption, duration: Ticks): Caption => ({
  ...caption,
  duration,
  words: caption.words?.map((offset) => Math.min(duration - 1, offset)),
});

export const withCaptionStart = (caption: Caption, start: Ticks): Caption => ({
  ...caption,
  start,
  duration: caption.start + caption.duration - start,
  words: shiftWords(caption.words, start - caption.start),
});

export const captionLimits = (items: Array<Caption>, id: string) => {
  const sorted = sortedCaptions(items);
  const index = sorted.findIndex((caption) => caption.id === id);
  const previous = sorted[index - 1];
  const next = sorted[index + 1];
  return {
    earliest: previous ? previous.start + previous.duration : 0,
    latest: next ? next.start : Number.POSITIVE_INFINITY,
  };
};

export const splitCaption = (items: Array<Caption>, id: string, time: Ticks, minimum: Ticks): Array<Caption> => {
  const caption = items.find((item) => item.id === id);
  if (!caption || time - caption.start < minimum || caption.start + caption.duration - time < minimum) return items;
  const tokens = captionTokens(caption);
  const local = time - caption.start;
  const timed = caption.words?.length === tokens.length ? caption.words : null;
  const spokenCut = timed ? timed.findIndex((offset) => offset >= local) : -1;
  const guess = spokenCut >= 0 ? spokenCut : Math.round((tokens.length * local) / caption.duration);
  const cut = Math.min(tokens.length - 1, Math.max(1, timed && spokenCut < 0 ? tokens.length - 1 : guess));
  const isSplittable = tokens.length > 1;
  const head = isSplittable ? tokens.slice(0, cut).join(' ') : caption.text;
  const tail = isSplittable ? tokens.slice(cut).join(' ') : caption.text;
  const headWords = timed && isSplittable ? timed.slice(0, cut) : undefined;
  const tailWords = timed && isSplittable ? shiftWords(timed.slice(cut), local) : undefined;
  return items.flatMap((item) =>
    item.id === id
      ? [
          { ...item, duration: local, text: head, words: headWords },
          { id: uuidv4(), start: time, duration: item.start + item.duration - time, text: tail, words: tailWords },
        ]
      : [item],
  );
};

const mergedWords = (run: Array<Caption>) =>
  run.every((caption) => caption.words?.length === captionTokens(caption).length)
    ? run.flatMap((caption) => caption.words!.map((offset) => offset + caption.start - run[0].start))
    : undefined;

export const mergeCaptions = (items: Array<Caption>, ids: Array<string>): Array<Caption> => {
  const chosen = new Set(ids);
  const result: Array<Caption> = [];
  let run: Array<Caption> = [];
  const flush = () => {
    if (run.length > 1) {
      const last = run.at(-1)!;
      result.push({
        ...run[0],
        duration: last.start + last.duration - run[0].start,
        text: run
          .map((caption) => caption.text)
          .join(' ')
          .replace(/\s+/g, ' ')
          .trim(),
        words: mergedWords(run),
      });
    } else {
      result.push(...run);
    }
    run = [];
  };
  for (const caption of sortedCaptions(items)) {
    if (chosen.has(caption.id)) {
      run.push(caption);
    } else {
      flush();
      result.push(caption);
    }
  }
  flush();
  return result;
};

export const canMergeCaptions = (items: Array<Caption>, ids: Array<string>) => {
  const sorted = sortedCaptions(items);
  return sorted.some((caption, index) => ids.includes(caption.id) && ids.includes(sorted[index + 1]?.id ?? ''));
};

export const nextCaptionId = (items: Array<Caption>, id: string) => {
  const sorted = sortedCaptions(items);
  const index = sorted.findIndex((caption) => caption.id === id);
  return index >= 0 ? (sorted[index + 1]?.id ?? null) : null;
};

const captionShiftRange = (items: Array<Caption>, ids: Array<string>) => {
  const moving = new Set(ids);
  const sorted = sortedCaptions(items);
  let earliest = Number.NEGATIVE_INFINITY;
  let latest = Number.POSITIVE_INFINITY;
  let previousEnd = 0;
  sorted.forEach((caption) => {
    if (moving.has(caption.id)) earliest = Math.max(earliest, previousEnd - caption.start);
    else previousEnd = caption.start + caption.duration;
  });
  let nextStart = Number.POSITIVE_INFINITY;
  [...sorted].reverse().forEach((caption) => {
    if (moving.has(caption.id)) latest = Math.min(latest, nextStart - caption.start - caption.duration);
    else nextStart = caption.start;
  });
  return { earliest, latest };
};

const shiftCaptions = (items: Array<Caption>, ids: Array<string>, delta: Ticks) =>
  delta === 0
    ? items
    : items.map((caption) => (ids.includes(caption.id) ? { ...caption, start: caption.start + delta } : caption));

export const limitCaptionShift = (project: VideoProject, ids: Array<string>, delta: Ticks): Ticks => {
  const { earliest, latest } = captionShiftRange(project.captions?.items ?? [], ids);
  return Math.min(latest, Math.max(earliest, delta));
};

export const shiftSelectedCaptions = (project: VideoProject, ids: Array<string>, delta: Ticks): VideoProject => {
  const captions = project.captions;
  if (!captions?.items.some((caption) => ids.includes(caption.id))) return project;
  const items = shiftCaptions(captions.items, ids, limitCaptionShift(project, ids, delta));
  return items === captions.items ? project : { ...project, captions: { ...captions, items } };
};

export const captionText = (items: Array<Caption>) =>
  sortedCaptions(items)
    .map((caption) => caption.text.replace(/\s*\n\s*/g, ' '))
    .join('\n');
