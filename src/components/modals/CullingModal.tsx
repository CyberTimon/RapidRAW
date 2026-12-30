import { useState, useEffect, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import { XCircle, Loader2, Users } from 'lucide-react';
import clsx from 'clsx';
import {
  CullingSensitivity,
  CullingSettings,
  CullingSuggestions,
  ImageFlag,
  CullingProgress,
} from '../../types/library';
import { Invokes } from '../../types/invokes';
import Button from '../ui/Button';
import Switch from '../ui/Switch';
import SegmentedControl from '../ui/SegmentedControl';
import AiModelDownloadNotice from '../ui/AiModelDownloadNotice';
import Text from '../ui/Text';
import { TextColors, TextVariants } from '../../types/typography';
import { useLibraryStore } from '../../store/useLibraryStore';
import { showCullingResults } from '../../store/useReviewStore';
import { useModalGate } from '../../store/useUIStore';
import { getImageFlag } from '../../utils/imageFlags';

const CULL_TASK_ID = 'culling';
const PROTECTED_RATING = 2;
const SENSITIVITIES: Array<CullingSensitivity> = ['low', 'medium', 'high'];

interface CullingModalProps {
  isOpen: boolean;
  onClose(): void;
  imagePaths: string[];
}

export default function CullingModal({ isOpen, onClose, imagePaths }: CullingModalProps) {
  const { t } = useTranslation();
  const [isMounted, setIsMounted] = useState(false);
  const [show, setShow] = useState(false);
  const [stage, setStage] = useState<'settings' | 'progress' | 'failed'>('settings');
  const [progress, setProgress] = useState<CullingProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const runId = useRef(0);

  const [settings, setSettings] = useState<CullingSettings>({
    groupSimilar: true,
    similarity: 'medium',
    filterBlurry: true,
    blur: 'medium',
    detectClosedEyes: false,
  });

  const handleClose = () => {
    if (stage === 'progress') {
      invoke(Invokes.CancelAiTask, { taskId: CULL_TASK_ID }).catch(console.error);
    }
    runId.current += 1;
    onClose();
  };
  useModalGate(isOpen, handleClose);

  const sensitivityOptions = useMemo(
    () =>
      SENSITIVITIES.map((id) => ({
        id,
        label: t(`modals.culling.sensitivity.${id}`),
      })),
    [t],
  );

  useEffect(() => {
    if (isOpen) {
      setIsMounted(true);
      setStage('settings');
      setProgress(null);
      setError(null);
      const timer = setTimeout(() => setShow(true), 10);
      return () => clearTimeout(timer);
    }
    setShow(false);
    const timer = setTimeout(() => setIsMounted(false), 300);
    return () => clearTimeout(timer);
  }, [isOpen]);

  const handleStartCulling = async () => {
    const run = ++runId.current;
    const { imageRatings, imageList } = useLibraryStore.getState();
    const keep = new Set(
      imagePaths.filter(
        (path) => (imageRatings[path] ?? 0) >= PROTECTED_RATING || getImageFlag(imageList, path) === ImageFlag.Pick,
      ),
    );
    setProgress(null);
    setError(null);
    setStage('progress');
    const unlisten = await listen<CullingProgress>('culling-progress', (event) => {
      if (run === runId.current) setProgress(event.payload);
    });
    try {
      const result = await invoke<CullingSuggestions>(Invokes.CullImages, {
        paths: imagePaths,
        protectedPaths: Array.from(keep),
        settings,
      });
      if (run !== runId.current) return;
      if (result.failedPaths.length > 0) {
        toast.warn(t('modals.culling.failedNote', { count: result.failedPaths.length }));
      }
      if (result.similarGroups.length + result.blurryImages.length + result.closedEyes.length === 0) {
        toast.info(t('modals.culling.noIssuesDesc'));
      } else {
        showCullingResults(result, keep);
      }
      onClose();
    } catch (err) {
      if (run !== runId.current) return;
      setError(String(err));
      setStage('failed');
    } finally {
      unlisten();
    }
  };

  const renderSensitivity = (
    value: CullingSensitivity,
    onChange: (value: CullingSensitivity) => void,
    descriptionKey: 'similarityLevels' | 'blurLevels',
  ) => (
    <div className="mt-3 pl-4 border-l-2 border-border-color ml-1 space-y-2">
      <SegmentedControl options={sensitivityOptions} value={value} onChange={onChange} className="w-full max-w-72" />
      <Text variant={TextVariants.small} color={TextColors.secondary}>
        {t(`modals.culling.${descriptionKey}.${value}`)}
      </Text>
    </div>
  );

  const renderOption = (key: 'groupSimilar' | 'filterBlurry' | 'detectClosedEyes', children?: React.ReactNode) => (
    <div>
      <Switch
        label={t(`modals.culling.${key}`)}
        checked={settings[key]}
        onChange={(value) => setSettings((s) => ({ ...s, [key]: value }))}
      />
      <Text variant={TextVariants.small} color={TextColors.secondary} className="mt-1">
        {t(`modals.culling.${key}Desc`)}
      </Text>
      {settings[key] && children}
    </div>
  );

  const renderSettings = () => (
    <>
      <div className="flex items-center justify-center mb-4">
        <Users className="w-12 h-12 text-accent" />
      </div>
      <Text variant={TextVariants.title} className="mb-6 text-center">
        {t('modals.culling.title')}
      </Text>
      <div className="space-y-6 text-sm">
        {renderOption(
          'groupSimilar',
          renderSensitivity(
            settings.similarity,
            (similarity) => setSettings((s) => ({ ...s, similarity })),
            'similarityLevels',
          ),
        )}
        {renderOption(
          'filterBlurry',
          renderSensitivity(settings.blur, (blur) => setSettings((s) => ({ ...s, blur })), 'blurLevels'),
        )}
        {renderOption('detectClosedEyes')}
      </div>
      <Text variant={TextVariants.small} color={TextColors.secondary} className="mt-6">
        {t('modals.culling.protectedNote')}
      </Text>
      <div className="flex justify-end gap-3 mt-6">
        <button
          className="px-4 py-2 rounded-md text-text-secondary hover:bg-card-active transition-colors"
          onClick={handleClose}
        >
          {t('modals.culling.cancel')}
        </button>
        <Button
          onClick={handleStartCulling}
          disabled={!settings.groupSimilar && !settings.filterBlurry && !settings.detectClosedEyes}
        >
          {t('modals.culling.startCulling')}
        </Button>
      </div>
    </>
  );

  const renderProgress = () => (
    <div className="flex flex-col items-center justify-center min-h-48 gap-3">
      <Loader2 className="w-16 h-16 text-accent animate-spin" />
      <Text>{progress ? t(`modals.culling.stage.${progress.stage}`) : t('modals.culling.starting')}</Text>
      {progress && progress.total > 0 && progress.stage !== 'preparing' && (
        <>
          <div className="w-full bg-bg-primary rounded-full h-2.5">
            <div
              className="bg-accent h-2.5 rounded-full transition-[width] duration-200"
              style={{ width: `${(progress.current / progress.total) * 100}%` }}
            />
          </div>
          <Text variant={TextVariants.small} color={TextColors.secondary}>
            {t('modals.culling.progressCount', { current: progress.current, total: progress.total })}
          </Text>
        </>
      )}
      {progress?.stage === 'preparing' && (
        <div className="w-full">
          <AiModelDownloadNotice label={t('modals.culling.downloadingModel')} />
        </div>
      )}
      <button
        className="mt-2 px-4 py-2 rounded-md text-text-secondary hover:bg-card-active transition-colors"
        onClick={handleClose}
      >
        {t('modals.culling.cancel')}
      </button>
    </div>
  );

  const renderFailed = () => (
    <div className="flex flex-col items-center justify-center min-h-48 gap-2">
      <XCircle className="w-16 h-16 text-red-500" />
      <Text variant={TextVariants.heading} className="mt-2 text-center">
        {t('modals.culling.cullingFailed')}
      </Text>
      <Text>{error}</Text>
      <div className="mt-4">
        <Button onClick={handleClose}>{t('modals.culling.close')}</Button>
      </div>
    </div>
  );

  if (!isMounted) return null;

  return (
    <div
      className={clsx(
        'fixed inset-0 flex items-center justify-center z-50 bg-black/30 backdrop-blur-xs transition-opacity duration-300 ease-in-out',
        show ? 'opacity-100' : 'opacity-0',
      )}
      onClick={handleClose}
      role="dialog"
      aria-modal="true"
    >
      <div
        className={clsx(
          'bg-surface rounded-lg shadow-xl p-6 w-full max-w-3xl transform transition-all duration-300 ease-out',
          show ? 'scale-100 opacity-100 translate-y-0' : 'scale-95 opacity-0 -translate-y-4',
        )}
        onClick={(e) => e.stopPropagation()}
      >
        {stage === 'settings' && renderSettings()}
        {stage === 'progress' && renderProgress()}
        {stage === 'failed' && renderFailed()}
      </div>
    </div>
  );
}
