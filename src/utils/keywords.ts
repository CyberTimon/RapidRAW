import { ImageFile } from '../types/library';
import { KeywordNode } from '../types/organize';

export type KeywordPath = Array<string>;

export interface KeywordChange {
  add?: Array<KeywordPath>;
  remove?: Array<KeywordPath>;
}

export const KEYWORD_SET_SHORTCUTS = 9;

const NO_KEYWORDS: Array<KeywordPath> = [];

export const keywordKey = (path: KeywordPath) => path.join('\u001f');

export const keywordLeaf = (path: KeywordPath) => path[path.length - 1] ?? '';

export const keywordLabel = (path: KeywordPath) => path.join(' › ');

const foldName = (name: string) => name.toLowerCase().normalize('NFC');

const foldKey = (path: KeywordPath) => foldName(keywordKey(path));

const splitPath = (text: string, separator: string): KeywordPath =>
  text
    .split(separator)
    .map((segment) => segment.trim())
    .filter(Boolean);

export const parseKeyword = (text: string) => splitPath(text, '>');

export const keywordValue = (path: KeywordPath) => path.join('|');

export const parseKeywordValue = (value: string) => splitPath(value, value.includes('|') ? '|' : '>');

export const sortKeywords = (keywords: Array<KeywordPath>) =>
  [...keywords].sort(
    (a, b) => keywordLeaf(a).localeCompare(keywordLeaf(b)) || keywordLabel(a).localeCompare(keywordLabel(b)),
  );

export const sortKeywordSet = (keywords: Array<KeywordPath>) => [
  ...keywords.slice(0, KEYWORD_SET_SHORTCUTS),
  ...sortKeywords(keywords.slice(KEYWORD_SET_SHORTCUTS)),
];

export const hasKeyword = (keywords: Array<KeywordPath>, path: KeywordPath) => {
  const wanted = keywordKey(path).toLocaleLowerCase();
  return keywords.some((keyword) => keywordKey(keyword).toLocaleLowerCase() === wanted);
};

export const sameKeywords = (a: Array<KeywordPath>, b: Array<KeywordPath>) =>
  a === b || (a.length === b.length && a.every((path, index) => keywordKey(path) === keywordKey(b[index])));

export const keywordsOf = (image: Pick<ImageFile, 'keywords'> | null | undefined) => image?.keywords ?? NO_KEYWORDS;

export const applyKeywordChange = <T extends Pick<ImageFile, 'keywords' | 'from_ai'>>(
  image: T,
  { add = [], remove = [] }: KeywordChange,
): T => {
  const removed = new Set(remove.map(foldKey));
  const keywords = keywordsOf(image).filter((path) => !removed.has(foldKey(path)));
  const present = new Set(keywords.map(foldKey));
  for (const path of add) {
    if (present.has(foldKey(path))) continue;
    present.add(foldKey(path));
    keywords.push(path);
  }
  return {
    ...image,
    keywords,
    from_ai: (image.from_ai ?? NO_KEYWORDS).filter((path) => !removed.has(foldKey(path))),
  };
};

export interface FlatKeyword {
  path: KeywordPath;
  synonyms: Array<string>;
  container: boolean;
  count: number;
}

export const flattenKeywordTree = (nodes: Array<KeywordNode>, into: Array<FlatKeyword> = []) => {
  for (const node of nodes) {
    into.push({ path: node.path, synonyms: node.synonyms, container: node.flags.container, count: node.count });
    flattenKeywordTree(node.children, into);
  }
  return into;
};

export const keywordParentLabel = (path: KeywordPath) => path.slice(0, -1).join(' › ');

const expandKeyword = (keywords: Array<FlatKeyword>, path: KeywordPath): KeywordPath => {
  if (path.length !== 1) return path;
  const name = foldName(path[0]);
  if (keywords.some((keyword) => keyword.path.length === 1 && foldName(keyword.path[0]) === name)) return path;
  const hits = keywords.filter(
    (keyword) =>
      !keyword.container && [keywordLeaf(keyword.path), ...keyword.synonyms].some((other) => foldName(other) === name),
  );
  return hits.length === 1 ? hits[0].path : path;
};

export const resolveKeyword = (keywords: Array<FlatKeyword>, path: KeywordPath): KeywordPath =>
  expandKeyword(keywords, path).map((segment, index, found) => {
    const key = foldKey(found.slice(0, index + 1));
    const used = keywords.find((keyword) => keyword.count > 0 && foldKey(keyword.path) === key);
    return used ? keywordLeaf(used.path) : segment;
  });

export const matchKeywords = (keywords: Array<FlatKeyword>, text: string, limit = 8) => {
  const typed = parseKeyword(text);
  const needle = keywordLeaf(typed).toLocaleLowerCase();
  if (!needle) return [];
  const parents = typed.slice(0, -1).map((segment) => segment.toLocaleLowerCase());
  const rank = (keyword: FlatKeyword) => {
    if (keyword.container) return -1;
    const ancestors = keyword.path.slice(0, -1).map((segment) => segment.toLocaleLowerCase());
    if (parents.some((parent) => !ancestors.includes(parent))) return -1;
    const leaf = keywordLeaf(keyword.path).toLocaleLowerCase();
    if (leaf === needle) return 0;
    if (leaf.startsWith(needle)) return 1;
    if (keyword.synonyms.some((synonym) => synonym.toLocaleLowerCase().startsWith(needle))) return 2;
    if (leaf.includes(needle)) return 3;
    return -1;
  };
  return keywords
    .map((keyword) => ({ keyword, rank: rank(keyword) }))
    .filter(({ rank }) => rank >= 0)
    .sort(
      (a, b) =>
        a.rank - b.rank ||
        b.keyword.count - a.keyword.count ||
        keywordLabel(a.keyword.path).localeCompare(keywordLabel(b.keyword.path)),
    )
    .slice(0, limit)
    .map(({ keyword }) => keyword);
};

export const impliedKeywords = (keywords: Array<KeywordPath>) => {
  const assigned = new Set(keywords.map((path) => keywordKey(path).toLocaleLowerCase()));
  const implied = new Map<string, KeywordPath>();
  for (const path of keywords) {
    for (let depth = 1; depth < path.length; depth++) {
      const parent = path.slice(0, depth);
      const key = keywordKey(parent).toLocaleLowerCase();
      if (!assigned.has(key) && !implied.has(key)) implied.set(key, parent);
    }
  }
  return sortKeywords([...implied.values()]);
};

export interface KeywordUsage {
  path: KeywordPath;
  count: number;
}

export const keywordUsage = (images: Array<Pick<ImageFile, 'keywords'>>) => {
  const usage = new Map<string, KeywordUsage>();
  for (const image of images) {
    for (const path of keywordsOf(image)) {
      const key = keywordKey(path);
      const entry = usage.get(key);
      if (entry) entry.count += 1;
      else usage.set(key, { path, count: 1 });
    }
  }
  return sortKeywords([...usage.values()].map(({ path }) => path)).map((path) => usage.get(keywordKey(path))!);
};
