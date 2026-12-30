import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import type { ParseKeys } from 'i18next';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { Invokes } from '../../../types/invokes';
import { IptcFields, IptcLocation } from '../../../types/organize';
import { bumpMetaRevision, useOrganizeStore } from '../../../store/useOrganizeStore';
import { reportLibraryError, undoable } from '../../../utils/libraryOps';

type TextField = 'title' | 'caption' | 'creator' | 'copyright';
type LocationField = keyof IptcLocation;
type FieldId = TextField | LocationField;

const TEXT_FIELDS: Array<TextField> = ['title', 'caption', 'creator', 'copyright'];
const LOCATION_FIELDS: Array<LocationField> = ['sublocation', 'city', 'state', 'country', 'countryCode'];

type FieldValues = Record<FieldId, string>;

const EMPTY_VALUES: FieldValues = {
  title: '',
  caption: '',
  creator: '',
  copyright: '',
  sublocation: '',
  city: '',
  state: '',
  country: '',
  countryCode: '',
};

const isLocationField = (field: FieldId): field is LocationField => (LOCATION_FIELDS as Array<string>).includes(field);

type StoredMeta = Partial<Record<TextField, string>> & {
  location?: Partial<Record<string, string>> | null;
};

const readValues = (meta: StoredMeta = {}): FieldValues => {
  const location = meta.location ?? {};
  return {
    title: meta.title ?? '',
    caption: meta.caption ?? '',
    creator: meta.creator ?? '',
    copyright: meta.copyright ?? '',
    sublocation: location.sublocation ?? '',
    city: location.city ?? '',
    state: location.state ?? '',
    country: location.country ?? '',
    countryCode: location.country_code ?? '',
  };
};

const loadShownValues = async (paths: Array<string>) => {
  const metas = await invoke<Record<string, StoredMeta>>(Invokes.LoadMetaForPaths, { paths });
  return paths.map((path) => readValues(metas[path]));
};

const withField = (patch: IptcFields, field: FieldId, value: string): IptcFields =>
  isLocationField(field) ? { ...patch, location: { ...patch.location, [field]: value } } : { ...patch, [field]: value };

const patchedFields = (patch: IptcFields): Array<FieldId> => [
  ...TEXT_FIELDS.filter((field) => patch[field] !== undefined),
  ...LOCATION_FIELDS.filter((field) => patch.location?.[field] !== undefined),
];

interface MetaWrite {
  paths: Array<string>;
  patch: IptcFields;
}

const restoreWrites = (paths: Array<string>, before: Array<FieldValues>, fields: Array<FieldId>) => {
  const groups = new Map<string, MetaWrite>();
  paths.forEach((path, index) => {
    const patch = fields.reduce((next, field) => withField(next, field, before[index][field]), {} as IptcFields);
    const key = JSON.stringify(patch);
    const group = groups.get(key);
    if (group) group.paths.push(path);
    else groups.set(key, { paths: [path], patch });
  });
  return [...groups.values()];
};

const writeMeta = async (writes: Array<MetaWrite>) => {
  try {
    for (const { paths, patch } of writes) await invoke(Invokes.SetMetaForPaths, { paths, patch });
  } finally {
    bumpMetaRevision();
  }
};

const applyMetaPatch = async (paths: Array<string>, patch: IptcFields, label: string) => {
  if (paths.length === 0) return false;
  let before: Array<FieldValues>;
  try {
    before = await loadShownValues(paths);
  } catch (err) {
    reportLibraryError(err);
    return false;
  }
  return undoable(
    label,
    () => writeMeta([{ paths, patch }]),
    () => writeMeta(restoreWrites(paths, before, patchedFields(patch))),
  );
};

const sharedValue = (loaded: Array<FieldValues>, field: FieldId) => {
  const distinct = new Set(loaded.map((values) => values[field]));
  return { value: distinct.size === 1 ? [...distinct][0] : '', mixed: distinct.size > 1 };
};

function IptcField({
  field,
  mixed,
  multiline,
  onSave,
  value,
}: {
  field: FieldId;
  mixed: boolean;
  multiline?: boolean;
  onSave(value: string): void;
  value: string;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState(value);
  const editingRef = useRef(false);

  useEffect(() => {
    if (!editingRef.current) setDraft(value);
  }, [value]);

  const commit = () => {
    editingRef.current = false;
    const next = draft.trim();
    if (next !== value.trim() || (mixed && next)) onSave(next);
    else setDraft(value);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) => {
    e.stopPropagation();
    if (e.key === 'Enter' && (!multiline || !e.shiftKey)) {
      e.preventDefault();
      (e.target as HTMLElement).blur();
    }
    if (e.key === 'Escape') {
      editingRef.current = false;
      setDraft(value);
      (e.target as HTMLElement).blur();
    }
  };

  const shared = {
    value: draft,
    placeholder: mixed ? t('metadata.iptc.mixed') : undefined,
    onFocus: () => (editingRef.current = true),
    onChange: (e: React.ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) => setDraft(e.target.value),
    onBlur: commit,
    onKeyDown: handleKeyDown,
    className: clsx(
      'w-full bg-bg-secondary/40 border border-surface/50 rounded-sm px-2 py-1 text-xs text-text-primary outline-hidden',
      'hover:bg-bg-secondary/80 hover:border-text-tertiary/40 focus:border-accent focus:bg-bg-secondary transition-colors',
      mixed && 'placeholder:italic placeholder:text-text-tertiary',
    ),
  };

  return (
    <label className={clsx('flex gap-3 py-1 px-2', multiline ? 'items-start' : 'items-center')}>
      <Text
        variant={TextVariants.small}
        color={TextColors.secondary}
        weight={TextWeights.medium}
        className={clsx('w-24 shrink-0 truncate', multiline && 'mt-1')}
      >
        {t(`metadata.iptc.fields.${field}` as ParseKeys)}
      </Text>
      {multiline ? (
        <textarea rows={3} {...shared} className={clsx(shared.className, 'resize-none')} />
      ) : (
        <input type="text" {...shared} />
      )}
    </label>
  );
}

export default function IptcEditor({ targetPaths }: { targetPaths: Array<string> }) {
  const { t } = useTranslation();
  const revision = useOrganizeStore((state) => state.metaRevision);
  const [loaded, setLoaded] = useState<Array<FieldValues>>([]);
  const paths = useMemo(() => [...new Set(targetPaths)], [targetPaths.join('\n')]);

  useEffect(() => setLoaded([]), [paths]);

  useEffect(() => {
    let cancelled = false;
    loadShownValues(paths)
      .catch(() => paths.map(() => ({ ...EMPTY_VALUES })))
      .then((values) => !cancelled && setLoaded(values));
    return () => {
      cancelled = true;
    };
  }, [paths, revision]);

  const state = useMemo(
    () =>
      Object.fromEntries(
        [...TEXT_FIELDS, ...LOCATION_FIELDS].map((field) => [field, sharedValue(loaded, field)]),
      ) as Record<FieldId, { value: string; mixed: boolean }>,
    [loaded],
  );

  const save = (field: FieldId, value: string) => {
    const name = t(`metadata.iptc.fields.${field}` as ParseKeys);
    void applyMetaPatch(paths, withField({}, field, value), t('library.navigator.actions.edit', { name }));
  };

  const renderField = (field: FieldId, multiline = false) => (
    <IptcField
      key={field}
      field={field}
      value={state[field].value}
      mixed={state[field].mixed}
      multiline={multiline}
      onSave={(value) => save(field, value)}
    />
  );

  return (
    <div className="flex flex-col gap-0.5">
      {renderField('title')}
      {renderField('caption', true)}
      {renderField('creator')}
      {renderField('copyright')}
      <Text
        variant={TextVariants.small}
        color={TextColors.primary}
        weight={TextWeights.semibold}
        className="uppercase tracking-wider px-2 pt-3 pb-1"
      >
        {t('metadata.iptc.location')}
      </Text>
      {LOCATION_FIELDS.map((field) => renderField(field))}
    </div>
  );
}
