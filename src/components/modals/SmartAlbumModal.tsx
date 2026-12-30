import { useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { FolderTree, Plus, X } from 'lucide-react';
import type { ParseKeys, TFunction } from 'i18next';
import Button from '../ui/Button';
import Dropdown from '../ui/Dropdown';
import Input from '../ui/Input';
import SegmentedControl from '../ui/SegmentedControl';
import Text from '../ui/Text';
import { TextColors, TextVariants } from '../../types/typography';
import { Invokes } from '../../types/invokes';
import { useOrganizeStore } from '../../store/useOrganizeStore';
import { createAlbum, editSmartAlbum } from '../../utils/libraryOps';
import { keywordLabel, keywordLeaf, keywordValue, parseKeywordValue } from '../../utils/keywords';
import {
  RULE_FIELDS,
  RuleCondition,
  RuleGroup,
  RuleMatch,
  RuleNode,
  RuleOp,
  newCondition,
  newGroup,
  opValueKind,
  queryToRule,
  ruleField,
  ruleToQuery,
} from '../../utils/smartRules';
import KeywordField from '../panel/library/KeywordField';
import LibraryModalFrame from './LibraryModalFrame';

type Mode = 'rules' | 'query';

const MATCHES: Array<RuleMatch> = ['all', 'any', 'none'];
const UNITS = ['d', 'w', 'm', 'y'];
const COUNT_DELAY_MS = 300;
const COLOR_CHOICES = new Set(['red', 'yellow', 'green', 'blue', 'purple']);

export const choiceLabel = (t: TFunction, choice: string) =>
  COLOR_CHOICES.has(choice)
    ? t(`contextMenus.colors.${choice}` as ParseKeys)
    : /^\d$/.test(choice)
      ? choice
      : t(`library.smartAlbum.values.${choice}` as ParseKeys);

const inputClass =
  'h-8 min-w-0 rounded-md border border-border-color bg-bg-primary px-2 text-xs text-text-primary outline-hidden focus:border-accent [color-scheme:var(--app-color-scheme)]';

function ValueEditor({
  condition,
  onChange,
}: {
  condition: RuleCondition;
  onChange(patch: Partial<RuleCondition>): void;
}) {
  const { t } = useTranslation();
  const kind = opValueKind(condition.field, condition.op);
  const def = ruleField(condition.field);
  const stop = (e: React.KeyboardEvent) => e.stopPropagation();

  if (kind === 'none') return null;

  if (kind === 'choice') {
    return (
      <Dropdown
        className="min-w-0"
        triggerClassName="bg-bg-primary h-8 text-xs"
        options={(def.choices ?? []).map((choice) => ({ value: choice, label: choiceLabel(t, choice) }))}
        value={condition.value}
        onChange={(value) => onChange({ value })}
      />
    );
  }

  if (kind === 'relative') {
    const match = condition.value.match(/^(\d*)([dwmy]?)$/);
    const amount = match?.[1] ?? '';
    const unit = match?.[2] || 'd';
    return (
      <div className="flex items-center gap-1.5 min-w-0">
        <input
          type="number"
          min={1}
          value={amount}
          onKeyDown={stop}
          onChange={(e) => onChange({ value: `${e.target.value}${unit}` })}
          className={clsx(inputClass, 'w-16')}
        />
        <Dropdown
          className="min-w-0 flex-1"
          triggerClassName="bg-bg-primary h-8 text-xs"
          options={UNITS.map((value) => ({ value, label: t(`library.smartAlbum.units.${value}` as ParseKeys) }))}
          value={unit}
          onChange={(value) => onChange({ value: `${amount}${value}` })}
        />
      </div>
    );
  }

  if (kind === 'keyword') {
    const path = parseKeywordValue(condition.value);
    return path.length > 0 ? (
      <div
        className="h-8 flex items-center justify-between gap-2 bg-bg-primary border border-border-color rounded-md px-2 min-w-0"
        data-tooltip={keywordLabel(path)}
      >
        <span className="text-xs text-text-primary truncate">{keywordLeaf(path)}</span>
        <button
          onClick={() => onChange({ value: '' })}
          className="text-text-secondary hover:text-text-primary shrink-0"
          data-tooltip={t('library.smartAlbum.clearValue')}
        >
          <X size={12} />
        </button>
      </div>
    ) : (
      <KeywordField
        className="h-8 bg-bg-primary border border-border-color focus-within:border-accent rounded-md px-2 min-w-0"
        onSubmit={(keyword) => onChange({ value: keywordValue(keyword) })}
      />
    );
  }

  const type = kind === 'date' ? 'date' : kind === 'number' ? 'number' : 'text';
  const field = (value: string, key: 'value' | 'value2') => (
    <input
      type={type}
      value={value}
      onKeyDown={stop}
      onChange={(e) => onChange({ [key]: e.target.value })}
      className={clsx(inputClass, 'w-full')}
    />
  );
  return condition.op === 'between' ? (
    <div className="flex items-center gap-1.5 min-w-0">
      {field(condition.value, 'value')}
      <Text variant={TextVariants.small} className="shrink-0">
        {t('library.smartAlbum.and')}
      </Text>
      {field(condition.value2, 'value2')}
    </div>
  ) : (
    field(condition.value, 'value')
  );
}

export function ConditionRow({
  condition,
  onChange,
  onRemove,
}: {
  condition: RuleCondition;
  onChange(next: RuleCondition): void;
  onRemove(): void;
}) {
  const { t } = useTranslation();
  const def = ruleField(condition.field);
  const fieldOptions = useMemo(
    () =>
      RULE_FIELDS.map((field) => ({ value: field.id, label: t(`library.smartAlbum.fields.${field.id}` as ParseKeys) })),
    [t],
  );

  const changeField = (field: string) => {
    if (field === condition.field) return;
    onChange({ ...newCondition(field), id: condition.id });
  };

  const changeOp = (op: RuleOp) => {
    const before = opValueKind(condition.field, condition.op);
    const after = opValueKind(condition.field, op);
    onChange({
      ...condition,
      op,
      value:
        before === after
          ? condition.value
          : after === 'relative'
            ? '30d'
            : (def.choices?.[def.choices.length - 1] ?? ''),
      value2: op === 'between' ? condition.value2 : '',
    });
  };

  return (
    <div className="grid grid-cols-[minmax(0,10rem)_minmax(0,10rem)_minmax(0,1fr)_auto] items-center gap-2">
      <Dropdown
        searchable
        triggerClassName="bg-bg-primary h-8 text-xs"
        options={fieldOptions}
        value={condition.field}
        onChange={changeField}
      />
      <Dropdown
        triggerClassName="bg-bg-primary h-8 text-xs"
        options={def.ops.map((op) => ({ value: op, label: t(`library.smartAlbum.ops.${op}` as ParseKeys) }))}
        value={condition.op}
        onChange={changeOp}
      />
      <div className="min-w-0">
        <ValueEditor condition={condition} onChange={(patch) => onChange({ ...condition, ...patch })} />
      </div>
      <button
        onClick={onRemove}
        className="p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-bg-primary"
        data-tooltip={t('library.smartAlbum.removeRule')}
      >
        <X size={14} />
      </button>
    </div>
  );
}

function GroupEditor({
  group,
  onChange,
  onRemove,
  depth,
}: {
  group: RuleGroup;
  onChange(next: RuleGroup): void;
  onRemove?(): void;
  depth: number;
}) {
  const { t } = useTranslation();

  const updateChild = (index: number, next: RuleNode | null) =>
    onChange({
      ...group,
      children: next
        ? group.children.map((child, i) => (i === index ? next : child))
        : group.children.filter((_, i) => i !== index),
    });

  return (
    <div className={clsx('space-y-2', depth > 0 && 'border-l-2 border-border-color pl-3 py-1')}>
      <div className="flex items-center gap-2">
        <Dropdown
          className="w-48"
          triggerClassName="bg-bg-primary h-8 text-xs"
          options={MATCHES.map((match) => ({
            value: match,
            label: t(`library.smartAlbum.match.${match}` as ParseKeys),
          }))}
          value={group.match}
          onChange={(match) => onChange({ ...group, match })}
        />
        <div className="ml-auto flex items-center gap-1">
          <button
            onClick={() => onChange({ ...group, children: [...group.children, newCondition()] })}
            className="p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-bg-primary"
            data-tooltip={t('library.smartAlbum.addRule')}
          >
            <Plus size={14} />
          </button>
          <button
            onClick={() =>
              onChange({ ...group, children: [...group.children, newGroup('any', [newCondition(), newCondition()])] })
            }
            className="p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-bg-primary"
            data-tooltip={t('library.smartAlbum.addGroup')}
          >
            <FolderTree size={14} />
          </button>
          {onRemove && (
            <button
              onClick={onRemove}
              className="p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-bg-primary"
              data-tooltip={t('library.smartAlbum.removeGroup')}
            >
              <X size={14} />
            </button>
          )}
        </div>
      </div>
      {group.children.map((child, index) =>
        child.kind === 'rule' ? (
          <ConditionRow
            key={child.id}
            condition={child}
            onChange={(next) => updateChild(index, next)}
            onRemove={() => updateChild(index, null)}
          />
        ) : (
          <GroupEditor
            key={child.id}
            group={child}
            depth={depth + 1}
            onChange={(next) => updateChild(index, next)}
            onRemove={() => updateChild(index, null)}
          />
        ),
      )}
    </div>
  );
}

export default function SmartAlbumModal() {
  const { t } = useTranslation();
  const draft = useOrganizeStore((state) => state.smartAlbumDraft);
  const setOrganize = useOrganizeStore((state) => state.setOrganize);
  const [name, setName] = useState('');
  const [mode, setMode] = useState<Mode>('rules');
  const [root, setRoot] = useState<RuleGroup>(() => newGroup('all', [newCondition()]));
  const [queryText, setQueryText] = useState('');
  const [unsupported, setUnsupported] = useState(false);
  const [matchCount, setMatchCount] = useState<number | null>(null);
  const [isSaving, setIsSaving] = useState(false);

  useEffect(() => {
    if (!draft) return;
    const parsed = queryToRule(draft.rule);
    setName(draft.name);
    setRoot(parsed ?? newGroup('all', [newCondition()]));
    setQueryText(draft.rule);
    setMode(parsed ? 'rules' : 'query');
    setUnsupported(!parsed);
    setMatchCount(null);
  }, [draft]);

  const query = mode === 'rules' ? ruleToQuery(root) : queryText.trim();

  useEffect(() => {
    if (!draft || !query) {
      setMatchCount(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      invoke<Array<string>>(Invokes.LibraryQuery, { query, scope: { library: true } })
        .then((paths) => !cancelled && setMatchCount(paths.length))
        .catch(() => !cancelled && setMatchCount(null));
    }, COUNT_DELAY_MS);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [draft, query]);

  const close = () => setOrganize({ smartAlbumDraft: null });

  const switchMode = (next: Mode) => {
    if (next === mode) return;
    if (next === 'query') {
      setQueryText(ruleToQuery(root));
      setMode('query');
      return;
    }
    const parsed = queryToRule(queryText);
    setUnsupported(!parsed);
    if (parsed) {
      setRoot(parsed);
      setMode('rules');
    }
  };

  const save = async () => {
    if (!draft || !name.trim() || !query || isSaving) return;
    setIsSaving(true);
    const saved = draft.id
      ? await editSmartAlbum(draft.id, name.trim(), query)
      : (await createAlbum(draft.parent ?? null, name.trim(), 'smart', query)) !== null;
    setIsSaving(false);
    if (saved) close();
  };

  return (
    <LibraryModalFrame
      isOpen={!!draft}
      onClose={close}
      title={draft?.id ? t('library.smartAlbum.editTitle') : t('library.smartAlbum.newTitle')}
      widthClassName="max-w-3xl"
      footer={
        <>
          {matchCount !== null && (
            <Text variant={TextVariants.small} className="mr-auto">
              {t('library.smartAlbum.matches', { count: matchCount })}
            </Text>
          )}
          <Button
            className="bg-bg-primary shadow-transparent hover:bg-bg-primary text-white shadow-none"
            onClick={close}
            variant="ghost"
          >
            {t('library.smartAlbum.cancel')}
          </Button>
          <Button onClick={save} disabled={isSaving || !name.trim() || !query}>
            {draft?.id ? t('library.smartAlbum.saveChanges') : t('library.smartAlbum.create')}
          </Button>
        </>
      }
    >
      <div className="space-y-5">
        <Input
          autoFocus
          value={name}
          onChange={(e) => setName(e.target.value)}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (e.key === 'Enter') void save();
          }}
          placeholder={t('library.smartAlbum.namePlaceholder')}
          bgClassName="bg-bg-primary"
        />
        <SegmentedControl
          tone="subtle"
          options={[
            { id: 'rules' as Mode, label: t('library.smartAlbum.rules') },
            { id: 'query' as Mode, label: t('library.smartAlbum.query') },
          ]}
          value={mode}
          onChange={switchMode}
        />
        {mode === 'rules' ? (
          <GroupEditor group={root} depth={0} onChange={setRoot} />
        ) : (
          <div className="space-y-2">
            <textarea
              value={queryText}
              rows={4}
              spellCheck={false}
              onChange={(e) => {
                setQueryText(e.target.value);
                setUnsupported(false);
              }}
              onKeyDown={(e) => e.stopPropagation()}
              className="w-full rounded-md border border-border-color bg-bg-primary p-2 font-mono text-xs text-text-primary outline-hidden focus:border-accent resize-none"
            />
            {unsupported && (
              <Text variant={TextVariants.small} color={TextColors.secondary}>
                {t('library.smartAlbum.queryOnly')}
              </Text>
            )}
          </div>
        )}
      </div>
    </LibraryModalFrame>
  );
}
