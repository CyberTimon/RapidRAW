import { ImageFile } from '../types/library';
import { RuleCondition, RuleOp, queryToRule } from './smartRules';

const ADVANCED_QUERY_REGEX =
  /^(iso|aperture|f|shutter|s|focal|mm|rating|color|label|flag|kw|keyword|tag|taken|date|edited|added|type|ext|name|file|folder|title|caption|dur|duration|fps|camera|make|model|lens|dup|duplicate|city|country)(?=\s*[:<>=])\s*(?::)?\s*(>=|<=|>|<|=)?\s*(.+)$/i;

const NEEDS_QUOTES = /[\s()"]/;
const BARE_WORDS = new Set(['OR', 'AND']);
const SEARCH_TOKEN = /(?:[^\s"]+|"[^"]*"?)+/g;
const ALTERNATIVE_OPS = new Set<RuleOp>(['is', 'contains', 'isEmpty']);
const EXCLUSION_OPS = new Set<RuleOp>(['isNot', 'notContains', 'isEmpty', 'isNotEmpty']);
const FIELD_GROUPS: Record<string, string> = { city: 'place', country: 'place' };
const FLAGS = new Set(['pick', 'reject', 'none']);

type Matcher = (image: ImageFile, rating: number) => boolean;

const RATING_COMPARE: Partial<Record<RuleOp, (rating: number, value: number, upper: number) => boolean>> = {
  is: (rating, value) => rating === value,
  isNot: (rating, value) => rating !== value,
  atLeast: (rating, value) => rating >= value,
  atMost: (rating, value) => rating <= value,
  above: (rating, value) => rating > value,
  below: (rating, value) => rating < value,
  between: (rating, value, upper) => rating >= value && rating <= upper,
};

const tokensOf = (text: string): Array<string> => text.match(SEARCH_TOKEN) ?? [];

const isFieldTerm = (term: string) => ADVANCED_QUERY_REGEX.test(term.replace(/^-/, ''));

const isGrouped = (text: string) => /[()]/.test(text) || /\sOR\s/.test(text);

const isRawQuery = (text: string) => isGrouped(text) || tokensOf(text).length > 1;

const quoteValue = (value: string) =>
  /^"[^"]*"$/.test(value) || !NEEDS_QUOTES.test(value) ? value : `"${value.replace(/"/g, '')}"`;

const pillTerm = (pill: string) => {
  const trimmed = pill.trim();
  if (isRawQuery(trimmed)) return `(${trimmed})`;
  const negated = /^-\S/.test(trimmed);
  const term = negated ? trimmed.slice(1) : trimmed;
  const match = term.match(ADVANCED_QUERY_REGEX);
  const body = match
    ? `${match[1]}:${match[2] ?? ''}${quoteValue(match[3].trim())}`
    : BARE_WORDS.has(term)
      ? `"${term}"`
      : quoteValue(term);
  return body && negated ? `-${body}` : body;
};

export const splitPills = (text: string) => {
  const trimmed = text.trim();
  if (isGrouped(trimmed)) return [trimmed];
  const tokens = tokensOf(trimmed);
  const words = tokens.filter((token) => !isFieldTerm(token)).join(' ');
  return [...tokens.filter(isFieldTerm), ...(words ? [words] : [])];
};

const conditionMatcher = ({ field, op, value, value2 }: RuleCondition): Matcher | null => {
  const lower = value.trim().toLowerCase();
  const negated = op === 'isNot';
  const equality = op === 'is' || negated;
  if (field === 'rating') {
    const compare = RATING_COMPARE[op];
    const first = Number(value);
    const second = Number(value2);
    const valid = !!lower && !Number.isNaN(first) && (op !== 'between' || (!!value2.trim() && !Number.isNaN(second)));
    return compare && valid ? (_, rating) => compare(rating, first, second) : null;
  }
  if (field === 'flag' && equality && FLAGS.has(lower)) {
    return (image) => ((image.flag ?? 'none') === lower) !== negated;
  }
  if (field === 'label' && equality && lower) {
    return (image) => ((image.label?.toLowerCase() || 'none') === lower) !== negated;
  }
  if (field === 'type' && equality && lower === 'raw') return (image) => image.is_raw !== negated;
  if (field === 'type' && equality && lower === 'video') return (image) => !!image.is_video !== negated;
  if (field === 'type' && equality && lower === 'project') return (image) => !!image.is_video_project !== negated;
  if (field === 'edited' && (op === 'ever' || op === 'never')) return (image) => image.is_edited === (op === 'ever');
  if (field === 'kw' && (op === 'isEmpty' || op === 'isNotEmpty')) {
    return (image) => ((image.keywords?.length ?? 0) === 0) === (op === 'isEmpty');
  }
  return null;
};

const allMatcher = (matchers: Array<Matcher | null>): Matcher | null =>
  matchers.length > 0 && matchers.every((matcher): matcher is Matcher => !!matcher)
    ? (image, rating) => matchers.every((matcher) => matcher(image, rating))
    : null;

export interface PillInfo {
  term: string;
  conditions: Array<RuleCondition>;
  editable: boolean;
  key: string | null;
  matcher: Matcher | null;
}

export const describePill = (pill: string): PillInfo => {
  const term = pillTerm(pill);
  const rule = term ? queryToRule(term) : null;
  const rules =
    rule?.match === 'all' && rule.children.every((child) => child.kind === 'rule')
      ? (rule.children as Array<RuleCondition>)
      : [];
  const plainText = rules.length > 1 && rules.every((condition) => condition.field === 'text');
  const shown = rules.length > 1 ? rules.filter((condition) => !EXCLUSION_OPS.has(condition.op)) : rules;
  const conditions = plainText ? [] : shown.length > 0 ? shown : rules;
  const fields = new Set(conditions.map((condition) => FIELD_GROUPS[condition.field] ?? condition.field));
  const [field] = fields;
  const isAlternative =
    fields.size === 1 && field !== 'text' && conditions.every((condition) => ALTERNATIVE_OPS.has(condition.op));
  return {
    term,
    conditions,
    editable: rules.length === 1,
    key: isAlternative ? field : null,
    matcher: allMatcher(rules.map(conditionMatcher)),
  };
};

export interface CompiledPills {
  infos: Array<PillInfo>;
  groups: Array<Array<number>>;
  client: Array<Matcher>;
  server: Array<string>;
  rule: Array<string>;
}

const compiled = new WeakMap<Array<string>, CompiledPills>();

export const compilePills = (pills: Array<string>): CompiledPills => {
  const cached = compiled.get(pills);
  if (cached) return cached;
  const infos = pills.map(describePill);
  const groups: Array<Array<number>> = [];
  const byKey = new Map<string, Array<number>>();
  infos.forEach((info, index) => {
    if (!info.term) return;
    const group = info.key ? byKey.get(info.key) : undefined;
    if (group) {
      group.push(index);
      return;
    }
    groups.push([index]);
    if (info.key) byKey.set(info.key, groups[groups.length - 1]);
  });
  const result: CompiledPills = { infos, groups, client: [], server: [], rule: [] };
  for (const group of groups) {
    const terms = group.map((index) => infos[index].term);
    const term = terms.length > 1 ? `(${terms.join(' OR ')})` : terms[0];
    const matchers = group.map((index) => infos[index].matcher);
    result.rule.push(term);
    if (matchers.every((matcher): matcher is Matcher => !!matcher)) {
      result.client.push(
        matchers.length === 1 ? matchers[0] : (image, rating) => matchers.some((matcher) => matcher(image, rating)),
      );
    } else {
      result.server.push(term);
    }
  }
  compiled.set(pills, result);
  return result;
};

export const samePill = (a: string, b: string) => pillTerm(a).toLowerCase() === pillTerm(b).toLowerCase();
