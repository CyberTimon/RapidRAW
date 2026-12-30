import { useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import { AlertTriangle, FolderOpen, Loader2 } from 'lucide-react';
import type { ParseKeys } from 'i18next';
import Button from '../ui/Button';
import SegmentedControl from '../ui/SegmentedControl';
import Switch from '../ui/Switch';
import Text from '../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';
import { Invokes } from '../../types/invokes';
import { CatalogApp, CatalogPreview } from '../../types/organize';
import { noteUserImport, openCatalogImport, useOrganizeStore } from '../../store/useOrganizeStore';
import LibraryModalFrame from './LibraryModalFrame';

const COUNT_KEYS = [
  'roots',
  'foldersNotFound',
  'images',
  'notFound',
  'virtualCopies',
  'rated',
  'picks',
  'rejects',
  'labeled',
  'withText',
  'withKeywords',
  'withGps',
  'withDevelop',
  'keywords',
  'albums',
  'groups',
  'smartAlbums',
  'smartAsAlbums',
];

const APP_NAMES: Record<CatalogApp, string> = {
  lightroom: 'Lightroom Classic',
  darktable: 'darktable',
  digikam: 'digiKam',
  captureone: 'Capture One',
};

const APP_OPTIONS = (Object.keys(APP_NAMES) as Array<CatalogApp>).map((id) => ({ id, label: APP_NAMES[id] }));

type Source = 'catalog' | 'library' | 'database' | 'session';

const sourceOf = (app: CatalogApp, path: string): Source => {
  if (app === 'darktable') return 'library';
  if (app === 'digikam') return 'database';
  return app === 'captureone' && /\.cosessiondb$/i.test(path) ? 'session' : 'catalog';
};

const camel = (key: string) => key.replace(/_([a-z])/g, (_, letter: string) => letter.toUpperCase());

const countsOf = (preview: CatalogPreview) => {
  const source = (preview.counts ?? preview) as Record<string, unknown>;
  const counts: Record<string, number> = {};
  for (const [key, value] of Object.entries(source)) {
    if (typeof value === 'number') counts[camel(key)] = value;
  }
  return counts;
};

type Phase = 'choosing' | 'loading' | 'ready' | 'failed' | 'starting';

export default function CatalogImportModal() {
  const { t } = useTranslation();
  const target = useOrganizeStore((state) => state.catalogImport);
  const setOrganize = useOrganizeStore((state) => state.setOrganize);
  const [phase, setPhase] = useState<Phase>('loading');
  const [preview, setPreview] = useState<CatalogPreview | null>(null);
  const [error, setError] = useState('');
  const [startFromEdits, setStartFromEdits] = useState(false);
  const [keepSynced, setKeepSynced] = useState(true);

  useEffect(() => {
    if (!target) return;
    setPreview(null);
    setStartFromEdits(false);
    if (!target.path) {
      setPhase('choosing');
      return;
    }
    let cancelled = false;
    setPhase('loading');
    invoke<CatalogPreview>(Invokes.ImportCatalogPreview, { app: target.app, path: target.path })
      .then((result) => {
        if (cancelled) return;
        setPreview(result);
        setKeepSynced(!result.importedBefore || !!result.linked);
        setPhase('ready');
      })
      .catch((err) => {
        if (cancelled) return;
        setError(String(err));
        setPhase('failed');
      });
    return () => {
      cancelled = true;
    };
  }, [target]);

  const counts = useMemo(() => (preview ? countsOf(preview) : {}), [preview]);
  const warnings = Array.isArray(preview?.warnings) ? preview.warnings : [];
  const shownCounts = COUNT_KEYS.filter((key) => (counts[key] ?? 0) > 0);

  const close = () => setOrganize({ catalogImport: null });

  const chooseApp = (next: CatalogApp) => {
    if (next !== target?.app) setOrganize({ catalogImport: { app: next, path: '' } });
  };

  const start = async () => {
    if (!target) return;
    setPhase('starting');
    try {
      const jobId = await invoke<string>(Invokes.ImportCatalogApply, {
        app: target.app,
        path: target.path,
        options: { startFromEdits, keepSynced },
      });
      noteUserImport(jobId);
      close();
    } catch (err) {
      console.error('Failed to start the import:', err);
      toast.error(String(err));
      setPhase('ready');
    }
  };

  const app = target?.app ?? 'lightroom';
  const path = target?.path ?? '';
  const fileName = path.split(/[\\/]/).pop() ?? '';
  const source = sourceOf(app, path);

  return (
    <LibraryModalFrame
      isOpen={!!target}
      onClose={close}
      title={t('library.importCatalog.heading')}
      footer={
        <>
          <Button
            className="bg-bg-primary shadow-transparent hover:bg-bg-primary text-white shadow-none"
            onClick={close}
            variant="ghost"
          >
            {t('library.importCatalog.cancel')}
          </Button>
          <Button onClick={start} disabled={phase !== 'ready' || (counts.images ?? 0) === 0}>
            {phase === 'starting' && <Loader2 size={14} className="animate-spin mr-2" />}
            {t('library.importCatalog.import')}
          </Button>
        </>
      }
    >
      <div className="space-y-5">
        <SegmentedControl
          tone="subtle"
          options={APP_OPTIONS}
          value={app}
          onChange={chooseApp}
          disabled={phase === 'starting'}
        />

        <div className="flex items-center justify-between gap-3">
          <Text variant={TextVariants.small} className="truncate" data-tooltip={path || undefined}>
            {fileName}
          </Text>
          <Button
            className="bg-bg-primary text-text-primary shrink-0"
            onClick={() => void openCatalogImport(app)}
            disabled={phase === 'starting'}
          >
            <FolderOpen size={15} className="mr-2" />
            {t(`library.importCatalog.choose.${app}` as ParseKeys)}
          </Button>
        </div>

        {phase === 'loading' && (
          <div className="flex items-center gap-2 py-6 justify-center">
            <Loader2 size={16} className="animate-spin text-text-secondary" />
            <Text color={TextColors.secondary}>{t(`library.importCatalog.reading.${source}` as ParseKeys)}</Text>
          </div>
        )}

        {phase === 'failed' && (
          <Text color={TextColors.error}>{t(`library.importCatalog.failed.${source}` as ParseKeys, { error })}</Text>
        )}

        {(phase === 'ready' || phase === 'starting') && (
          <>
            <div className="grid grid-cols-2 gap-x-6 gap-y-1.5 bg-bg-primary rounded-lg p-4">
              {shownCounts.map((key) => (
                <div key={key} className="flex items-center justify-between gap-3">
                  <Text variant={TextVariants.small}>{t(`library.importCatalog.counts.${key}` as ParseKeys)}</Text>
                  <Text
                    variant={TextVariants.small}
                    color={TextColors.primary}
                    weight={TextWeights.semibold}
                    className="tabular-nums"
                  >
                    {counts[key].toLocaleString()}
                  </Text>
                </div>
              ))}
              {shownCounts.length === 0 && (
                <Text variant={TextVariants.small} className="col-span-2">
                  {t(`library.importCatalog.empty.${source}` as ParseKeys)}
                </Text>
              )}
            </div>

            {app === 'lightroom' && (
              <>
                <Switch
                  checked={startFromEdits}
                  onChange={setStartFromEdits}
                  label={t('library.importCatalog.startFromEdits')}
                  tooltip={t('library.importCatalog.startFromEditsTooltip')}
                />
                <Switch
                  checked={keepSynced}
                  onChange={setKeepSynced}
                  label={t('library.importCatalog.keepSynced')}
                  tooltip={t('library.importCatalog.keepSyncedTooltip')}
                />
              </>
            )}

            {warnings.length > 0 && (
              <div className="space-y-1.5">
                <Text
                  variant={TextVariants.small}
                  color={TextColors.primary}
                  weight={TextWeights.semibold}
                  className="flex items-center gap-1.5"
                >
                  <AlertTriangle size={13} className="text-yellow-400" />
                  {t('library.importCatalog.warnings', { count: warnings.length })}
                </Text>
                <ul className="max-h-32 overflow-y-auto custom-scrollbar space-y-1 pl-5 list-disc">
                  {warnings.map((warning, index) => (
                    <Text as="li" key={index} variant={TextVariants.small}>
                      {warning}
                    </Text>
                  ))}
                </ul>
              </div>
            )}
          </>
        )}
      </div>
    </LibraryModalFrame>
  );
}
