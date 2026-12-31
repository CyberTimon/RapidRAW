export type RuleMatch = 'all' | 'any' | 'none';

export type RuleOp =
  | 'is'
  | 'isNot'
  | 'atLeast'
  | 'atMost'
  | 'above'
  | 'below'
  | 'between'
  | 'before'
  | 'after'
  | 'inLast'
  | 'contains'
  | 'notContains'
  | 'isEmpty'
  | 'isNotEmpty'
  | 'never'
  | 'ever';

export type RuleValueKind = 'none' | 'text' | 'number' | 'date' | 'relative' | 'keyword' | 'choice';

export interface RuleCondition {
  kind: 'rule';
  id: string;
  field: string;
  op: RuleOp;
  value: string;
  value2: string;
}

export interface RuleGroup {
  kind: 'group';
  id: string;
  match: RuleMatch;
  children: Array<RuleNode>;
}

export type RuleNode = RuleCondition | RuleGroup;

export interface RuleFieldDef {
  id: string;
  ops: Array<RuleOp>;
  kind: 'text' | 'number' | 'date' | 'keyword' | 'choice';
  choices?: Array<string>;
}

export const RULE_FIELDS: Array<RuleFieldDef> = [
  { id: 'rating', ops: ['is', 'isNot', 'atLeast', 'atMost'], kind: 'choice', choices: ['0', '1', '2', '3', '4', '5'] },
  { id: 'flag', ops: ['is', 'isNot'], kind: 'choice', choices: ['pick', 'reject', 'none'] },
  {
    id: 'label',
    ops: ['is', 'isNot'],
    kind: 'choice',
    choices: ['red', 'yellow', 'green', 'blue', 'purple', 'none'],
  },
  { id: 'kw', ops: ['contains', 'notContains', 'isEmpty', 'isNotEmpty'], kind: 'keyword' },
  { id: 'taken', ops: ['is', 'before', 'after', 'between', 'inLast'], kind: 'date' },
  { id: 'edited', ops: ['inLast', 'before', 'after', 'ever', 'never'], kind: 'date' },
  { id: 'added', ops: ['inLast', 'before', 'after', 'between'], kind: 'date' },
  { id: 'camera', ops: ['contains', 'notContains'], kind: 'text' },
  { id: 'lens', ops: ['contains', 'notContains'], kind: 'text' },
  { id: 'iso', ops: ['is', 'atLeast', 'atMost', 'above', 'below', 'between'], kind: 'number' },
  { id: 'aperture', ops: ['is', 'atLeast', 'atMost', 'above', 'below', 'between'], kind: 'number' },
  { id: 'shutter', ops: ['is', 'atLeast', 'atMost', 'above', 'below', 'between'], kind: 'text' },
  { id: 'focal', ops: ['is', 'atLeast', 'atMost', 'above', 'below', 'between'], kind: 'number' },
  { id: 'type', ops: ['is', 'isNot'], kind: 'choice', choices: ['raw', 'jpeg', 'photo', 'video', 'project'] },
  { id: 'ext', ops: ['is', 'isNot'], kind: 'text' },
  { id: 'name', ops: ['contains', 'notContains'], kind: 'text' },
  { id: 'folder', ops: ['contains', 'notContains'], kind: 'text' },
  { id: 'title', ops: ['contains', 'notContains'], kind: 'text' },
  { id: 'caption', ops: ['contains', 'notContains'], kind: 'text' },
  { id: 'text', ops: ['contains', 'notContains'], kind: 'text' },
  { id: 'dur', ops: ['atLeast', 'atMost', 'above', 'below'], kind: 'text' },
  { id: 'fps', ops: ['atLeast', 'atMost', 'above', 'below'], kind: 'number' },
  { id: 'city', ops: ['is', 'isNot', 'isEmpty', 'isNotEmpty'], kind: 'text' },
  { id: 'country', ops: ['is', 'isNot', 'isEmpty', 'isNotEmpty'], kind: 'text' },
  { id: 'dup', ops: ['is'], kind: 'choice', choices: ['no', 'yes'] },
  { id: 'vc', ops: ['is'], kind: 'choice', choices: ['no', 'yes'] },
];

const FIELD_ALIASES: Record<string, string> = {
  f: 'aperture',
  s: 'shutter',
  mm: 'focal',
  color: 'label',
  keyword: 'kw',
  tag: 'kw',
  date: 'taken',
  file: 'name',
  make: 'camera',
  model: 'camera',
  duration: 'dur',
  duplicate: 'dup',
};

const FIELD_NAMES = [...RULE_FIELDS.map((field) => field.id), ...Object.keys(FIELD_ALIASES)].filter(
  (name) => name !== 'text',
);

const fieldById = new Map(RULE_FIELDS.map((field) => [field.id, field]));

export const ruleField = (id: string) => fieldById.get(id) ?? fieldById.get('text')!;

export const opValueKind = (field: string, op: RuleOp): RuleValueKind => {
  if (['isEmpty', 'isNotEmpty', 'never', 'ever'].includes(op)) return 'none';
  if (op === 'inLast') return 'relative';
  const def = ruleField(field);
  if (def.kind === 'date') return 'date';
  return def.kind;
};

let nextId = 0;
const newId = () => `r${++nextId}`;

export const newCondition = (field = 'rating'): RuleCondition => {
  const def = ruleField(field);
  return {
    kind: 'rule',
    id: newId(),
    field,
    op: def.ops[0],
    value: def.choices?.[def.choices.length - 1] ?? (def.ops[0] === 'inLast' ? '30d' : ''),
    value2: '',
  };
};

export const newGroup = (match: RuleMatch = 'all', children: Array<RuleNode> = []): RuleGroup => ({
  kind: 'group',
  id: newId(),
  match,
  children,
});

const NEEDS_QUOTES = /[\s()"<>=:]|^-|\.\.|^OR$/;

const quote = (value: string) => {
  const clean = value.trim().replace(/"/g, '');
  return NEEDS_QUOTES.test(clean) ? `"${clean}"` : clean;
};

const conditionTerm = ({ field, op, value, value2 }: RuleCondition): string | null => {
  const negate = (term: string | null) => (term ? `-${term}` : null);
  const bare = field === 'text';
  const plain = (text: string) => (text.trim() ? (bare ? quote(text) : `${field}:${quote(text)}`) : null);
  switch (op) {
    case 'is':
    case 'contains':
      return plain(value);
    case 'isNot':
    case 'notContains':
      return negate(plain(value));
    case 'atLeast':
      return value.trim() ? `${field}>=${quote(value)}` : null;
    case 'atMost':
      return value.trim() ? `${field}<=${quote(value)}` : null;
    case 'above':
    case 'after':
      return value.trim() ? `${field}>${quote(value)}` : null;
    case 'below':
    case 'before':
      return value.trim() ? `${field}<${quote(value)}` : null;
    case 'between':
      return value.trim() && value2.trim() ? `${field}:${value.trim()}..${value2.trim()}` : null;
    case 'inLast':
      return /^\d+[dwmy]$/.test(value.trim()) ? `${field}:${value.trim()}` : null;
    case 'isEmpty':
      return `${field}:none`;
    case 'isNotEmpty':
      return `-${field}:none`;
    case 'never':
      return `${field}:no`;
    case 'ever':
      return `${field}:yes`;
  }
};

const groupTerms = (group: RuleGroup) => group.children.map(nodeTerm).filter((term): term is string => !!term);

const nodeTerm = (node: RuleNode): string | null => {
  if (node.kind === 'rule') return conditionTerm(node);
  const terms = groupTerms(node);
  if (terms.length === 0) return null;
  if (node.match === 'all') return terms.length === 1 ? terms[0] : `(${terms.join(' ')})`;
  const joined = terms.length === 1 ? terms[0] : `(${terms.join(' OR ')})`;
  if (node.match === 'any') return joined;
  return terms.length > 1 ? `-${joined}` : `-(${joined})`;
};

export const ruleToQuery = (root: RuleGroup) =>
  root.match === 'all' ? groupTerms(root).join(' ') : (nodeTerm(root) ?? '');

type Token = { type: 'open' } | { type: 'close' } | { type: 'or' } | { type: 'not' } | { type: 'term'; text: string };

const tokenize = (query: string): Array<Token> => {
  const tokens: Array<Token> = [];
  let at = 0;
  while (at < query.length) {
    const char = query[at];
    if (/\s/.test(char)) {
      at += 1;
    } else if (char === '(') {
      tokens.push({ type: 'open' });
      at += 1;
    } else if (char === ')') {
      tokens.push({ type: 'close' });
      at += 1;
    } else if (char === '-' && at + 1 < query.length && !/\s/.test(query[at + 1])) {
      tokens.push({ type: 'not' });
      at += 1;
    } else {
      let end = at;
      let quoted = false;
      while (end < query.length && (quoted || !/[\s()]/.test(query[end]))) {
        if (query[end] === '"') quoted = !quoted;
        end += 1;
      }
      const text = query.slice(at, end);
      tokens.push(text === 'OR' ? { type: 'or' } : { type: 'term', text });
      at = end;
    }
  }
  return tokens;
};

type Ast = { type: 'and' | 'or'; items: Array<Ast> } | { type: 'not'; item: Ast } | { type: 'term'; text: string };

const parseTokens = (tokens: Array<Token>) => {
  let at = 0;
  const peek = () => tokens[at];
  const all = (nested: boolean): Ast => {
    const items: Array<Ast> = [];
    while (at < tokens.length) {
      const token = peek();
      if (token.type === 'close') {
        at += 1;
        if (nested) break;
      } else if (token.type === 'or') {
        at += 1;
      } else {
        items.push(any());
      }
    }
    return { type: 'and', items };
  };
  const endsTerm = () => !peek() || peek().type === 'close' || peek().type === 'or';
  const any = (): Ast => {
    const items = [unary()];
    while (peek()?.type === 'or') {
      at += 1;
      if (!endsTerm()) items.push(unary());
    }
    return items.length === 1 ? items[0] : { type: 'or', items };
  };
  const unary = (): Ast => {
    if (endsTerm()) return { type: 'and', items: [] };
    const token = tokens[at++];
    if (token.type === 'not') return { type: 'not', item: unary() };
    if (token.type === 'open') return all(true);
    if (token.type === 'term') return { type: 'term', text: token.text };
    return { type: 'and', items: [] };
  };
  return all(false);
};

const TERM_REGEX = new RegExp(`^(${FIELD_NAMES.join('|')})(?=\\s*[:<>=])\\s*:?\\s*(>=|<=|>|<|=)?\\s*(.*)$`, 'i');

const unquote = (value: string) => value.trim().replace(/^"(.*)"$/, '$1');

const parseTerm = (text: string): RuleCondition | null => {
  const match = text.match(TERM_REGEX);
  if (!match) return { kind: 'rule', id: newId(), field: 'text', op: 'contains', value: unquote(text), value2: '' };
  const field = FIELD_ALIASES[match[1].toLowerCase()] ?? match[1].toLowerCase();
  const def = ruleField(field);
  const symbol = match[2];
  const value = unquote(match[3]);
  const lower = value.toLowerCase();
  const condition = (op: RuleOp, first = value, second = ''): RuleCondition | null =>
    def.ops.includes(op) ? { kind: 'rule', id: newId(), field, op, value: first, value2: second } : null;
  const dated = def.kind === 'date';
  if (symbol === '>=') return condition(dated ? 'after' : 'atLeast');
  if (symbol === '<=') return condition(dated ? 'before' : 'atMost');
  if (symbol === '>') return condition(dated ? 'after' : 'above');
  if (symbol === '<') return condition(dated ? 'before' : 'below');
  if (lower === 'none' && def.ops.includes('isEmpty')) return condition('isEmpty', '');
  if (lower === 'no' && def.ops.includes('never')) return condition('never', '');
  if (lower === 'yes' && def.ops.includes('ever')) return condition('ever', '');
  if (/^\d+[dwmy]$/.test(lower) && def.ops.includes('inLast')) return condition('inLast', lower);
  if (value.includes('..')) {
    const [first, second] = value.split('..');
    return condition('between', first, second);
  }
  return condition(def.ops.includes('is') ? 'is' : 'contains');
};

const NEGATED: Partial<Record<RuleOp, RuleOp>> = {
  is: 'isNot',
  isNot: 'is',
  contains: 'notContains',
  notContains: 'contains',
  isEmpty: 'isNotEmpty',
  isNotEmpty: 'isEmpty',
};

const toNode = (ast: Ast): RuleNode | null => {
  if (ast.type === 'term') return parseTerm(ast.text);
  if (ast.type !== 'not') {
    const children = ast.items.map(toNode);
    if (children.some((child) => !child)) return null;
    const nodes = children as Array<RuleNode>;
    if (ast.type === 'and' && nodes.length === 1) return nodes[0];
    return newGroup(ast.type === 'and' ? 'all' : 'any', nodes);
  }
  const inner = toNode(ast.item);
  if (!inner) return null;
  if (inner.kind === 'rule') {
    const op = NEGATED[inner.op];
    return op && ruleField(inner.field).ops.includes(op) ? { ...inner, op } : null;
  }
  if (inner.match === 'any') return { ...inner, match: 'none' };
  if (inner.match === 'none') return { ...inner, match: 'any' };
  return null;
};

export const conditionQuery = (condition: RuleCondition) => conditionTerm(condition) ?? '';

export const queryToRule = (query: string): RuleGroup | null => {
  const trimmed = query.trim();
  if (!trimmed) return newGroup('all', [newCondition()]);
  const node = toNode(parseTokens(tokenize(trimmed)));
  if (!node) return null;
  if (node.kind === 'rule') return newGroup('all', [node]);
  return node.children.length === 0 ? newGroup('all', [newCondition()]) : node;
};
