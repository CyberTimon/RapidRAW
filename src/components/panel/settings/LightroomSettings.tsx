import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import { BookCopy, Loader2, PlugZap, RefreshCw, Unlink } from 'lucide-react';
import Button from '../../ui/Button';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { Invokes } from '../../../types/invokes';
import { LibraryJobEvent, LightroomBridgeCatalog, LightroomBridgeStatus } from '../../../types/organize';
import { baseName } from '../../../utils/libraryOps';
import { useUIStore } from '../../../store/useUIStore';
import { settingTitle } from './SettingItem';

export default function LightroomSettings() {
  const { t, i18n } = useTranslation();
  const [catalogs, setCatalogs] = useState<LightroomBridgeCatalog[]>([]);
  const [isInstalling, setIsInstalling] = useState(false);
  const [result, setResult] = useState<{ text: string; error?: boolean } | null>(null);

  const refresh = useCallback(() => {
    invoke<LightroomBridgeStatus>(Invokes.LrBridgeStatus)
      .then((status) => setCatalogs(status.catalogs))
      .catch((err) => console.error('Failed to read the Lightroom link:', err));
  }, []);

  useEffect(refresh, [refresh]);

  useEffect(() => {
    const unlisten = listen<LibraryJobEvent>('library-job', ({ payload }) => {
      if (payload.kind === 'import' && payload.state !== 'started' && payload.state !== 'progress') refresh();
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, [refresh]);

  if (catalogs.length === 0) return null;

  const formatWhen = (millis: number) =>
    new Date(millis).toLocaleString(i18n.language, { dateStyle: 'medium', timeStyle: 'short' });

  const pluginMissing = (catalog: LightroomBridgeCatalog) => !catalog.pluginInstalled && catalog.lastAck === null;

  const stateLine = (catalog: LightroomBridgeCatalog) => {
    const state = pluginMissing(catalog)
      ? t('settings.library.lightroom.pluginMissing')
      : catalog.applying
        ? t('settings.library.lightroom.applying')
        : catalog.pending > 0
          ? t('settings.library.lightroom.waiting', { count: catalog.pending })
          : catalog.lastAck !== null
            ? t('settings.library.lightroom.upToDate', { date: formatWhen(catalog.lastAck) })
            : t('settings.library.lightroom.neverApplied');
    return [
      state,
      catalog.syncedAt !== null && t('settings.library.lightroom.lastRead', { date: formatWhen(catalog.syncedAt) }),
      catalog.missing > 0 && t('settings.library.lightroom.missing', { count: catalog.missing }),
      catalog.failed > 0 && t('settings.library.lightroom.failed', { count: catalog.failed }),
    ]
      .filter(Boolean)
      .join(' · ');
  };

  const syncNow = (catalog: LightroomBridgeCatalog) => {
    setResult(null);
    invoke(Invokes.LinkedSync, { path: catalog.path }).catch((err) =>
      setResult({
        text: String(err) === 'catalogOpen' ? t('settings.library.lightroom.closeLightroom') : String(err),
        error: true,
      }),
    );
  };

  const stopSyncing = (catalog: LightroomBridgeCatalog) =>
    useUIStore.getState().setUI({
      confirmModalState: {
        isOpen: true,
        title: t('settings.library.lightroom.stopSyncing'),
        message: t('settings.library.lightroom.stopSyncingMessage', {
          name: catalog.name || baseName(catalog.path),
        }),
        confirmText: t('settings.library.lightroom.stopSyncing'),
        confirmVariant: 'destructive',
        onConfirm: () => {
          setResult(null);
          invoke(Invokes.UnlinkCatalog, { path: catalog.path })
            .then(refresh)
            .catch((err) => setResult({ text: String(err), error: true }));
        },
      },
    });

  const install = async () => {
    setIsInstalling(true);
    setResult(null);
    try {
      let path: string;
      try {
        path = await invoke<string>(Invokes.LrBridgeInstallPlugin, { dest: null });
      } catch (err) {
        const dest = await openDialog({
          directory: true,
          multiple: false,
          title: t('settings.library.lightroom.chooseFolder'),
        });
        if (typeof dest !== 'string') throw err;
        path = await invoke<string>(Invokes.LrBridgeInstallPlugin, { dest });
      }
      setResult({ text: t('settings.library.lightroom.installed', { path }) });
      refresh();
    } catch (err) {
      setResult({ text: String(err), error: true });
    } finally {
      setIsInstalling(false);
    }
  };

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between gap-4">
        <span className="block min-w-0">
          <Text as="span" variant={settingTitle} className="block">
            {t('settings.library.lightroom.title')}
          </Text>
          <Text as="span" variant={TextVariants.small} className="block mt-0.5">
            {t('settings.library.lightroom.description')}
          </Text>
        </span>
        <Button
          className="bg-bg-primary text-text-primary shrink-0"
          onClick={() => void install()}
          disabled={isInstalling}
        >
          {isInstalling ? <Loader2 size={15} className="animate-spin" /> : <PlugZap size={15} />}
          {t('settings.library.lightroom.install')}
        </Button>
      </div>
      <div className="rounded-lg border border-border-color divide-y divide-border-color">
        {catalogs.map((catalog) => (
          <div key={catalog.path} className="flex items-center gap-3 px-3 py-2.5">
            <BookCopy size={16} className="shrink-0 text-text-secondary" />
            <div className="min-w-0 flex-1">
              <Text
                variant={TextVariants.label}
                weight={TextWeights.medium}
                className="truncate"
                data-tooltip={catalog.path}
              >
                {catalog.name || baseName(catalog.path)}
              </Text>
              <Text
                variant={TextVariants.small}
                color={pluginMissing(catalog) || catalog.failed > 0 ? TextColors.error : TextColors.secondary}
                className="truncate"
              >
                {stateLine(catalog)}
              </Text>
            </div>
            <button
              onClick={() => syncNow(catalog)}
              className="p-2 text-text-secondary hover:text-text-primary hover:bg-surface rounded-md transition-colors"
              data-tooltip={t('settings.library.lightroom.syncNow')}
            >
              <RefreshCw size={16} />
            </button>
            <button
              onClick={() => stopSyncing(catalog)}
              className="p-2 text-text-secondary hover:text-red-400 hover:bg-surface rounded-md transition-colors"
              data-tooltip={t('settings.library.lightroom.stopSyncing')}
            >
              <Unlink size={16} />
            </button>
          </div>
        ))}
      </div>
      {result && (
        <Text
          variant={TextVariants.small}
          color={result.error ? TextColors.error : TextColors.success}
          className="break-all"
        >
          {result.text}
        </Text>
      )}
    </div>
  );
}
