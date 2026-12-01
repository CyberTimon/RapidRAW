import { useState, useEffect, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { CheckCircle, XCircle, Loader2, Users, Star, EyeOff, Lock } from 'lucide-react';
import { AnimatePresence, motion } from 'framer-motion';
import clsx from 'clsx';
import {
  CullingSensitivity,
  CullingSettings,
  CullingSuggestions,
  ImageAnalysisResult,
  ImageFlag,
  CullingProgress,
} from '../../types/library';
import { Invokes } from '../../types/invokes';
import Button from '../ui/Button';
import Switch from '../ui/Switch';
import Dropdown from '../ui/Dropdown';
import SegmentedControl from '../ui/SegmentedControl';
import AiModelDownloadNotice from '../ui/AiModelDownloadNotice';
import Text from '../ui/Text';
import { TextColors, TextVariants } from '../../types/typography';
import { useProcessStore } from '../../store/useProcessStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useModalGate } from '../../store/useUIStore';
import { getImageFlag } from '../../utils/imageFlags';

const EMPTY_THUMBNAILS: Record<string, string> = {};
const CULL_TASK_ID = 'culling';
const PROTECTED_RATING = 2;
const SENSITIVITIES: Array<CullingSensitivity> = ['low', 'medium', 'high'];

type CullAction = 'reject' | 'rate_one' | 'delete';
type Tab = 'similar' | 'blurry' | 'closedEyes';

interface CullingModalProps {
  isOpen: boolean;
  onClose(): void;
  imagePaths: string[];
  onApply(action: CullAction, paths: string[]): void;
}

interface CullTileProps {
  image: ImageAnalysisResult;
  thumbnail?: string;
  isRejected: boolean;
  isBest?: boolean;
  isProtected?: boolean;
  label?: string;
  onToggle(): void;
}

function CullTile({ image, thumbnail, isRejected, isBest, isProtected, label, onToggle }: CullTileProps) {
  const { t } = useTranslation();
  return (
    <button
      type="button"
      className={clsx(
        'relative group rounded-md overflow-hidden border-2 transition-colors aspect-square bg-bg-primary',
        isRejected ? 'border-red-500/70' : 'border-transparent hover:border-surface',
      )}
      onClick={onToggle}
    >
      <img
        src={thumbnail}
        alt={image.path}
        className={clsx('w-full h-full object-cover transition-opacity', isRejected && 'opacity-35 grayscale')}
      />
      <div className="absolute top-1.5 left-1.5 flex gap-1">
        {isBest && (
          <Text
            as="span"
            variant={TextVariants.small}
            color={TextColors.white}
            className="flex items-center gap-1 px-1.5 py-0.5 rounded bg-green-600/90"
          >
            <Star size={11} />
            {t('modals.culling.bestImage')}
          </Text>
        )}
        {isProtected && (
          <span className="p-1 rounded bg-black/60 text-white" data-tooltip={t('modals.culling.protected')}>
            <Lock size={11} />
          </span>
        )}
        {image.eyesClosed && (
          <span className="p-1 rounded bg-black/60 text-white" data-tooltip={t('modals.culling.eyesClosed')}>
            <EyeOff size={11} />
          </span>
        )}
      </div>
      {isRejected && <XCircle size={18} className="absolute top-1.5 right-1.5 text-red-500" />}
      {label && (
        <Text
          as="div"
          variant={TextVariants.small}
          color={TextColors.white}
          className="absolute bottom-0 left-0 right-0 p-1 bg-black/60 text-left"
        >
          {label}
        </Text>
      )}
    </button>
  );
}

const suggestedRejects = (suggestions: CullingSuggestions, protectedPaths: Set<string>) => {
  const rejects = new Set<string>();
  suggestions.similarGroups.forEach((group) =>
    group.slice(1).forEach((image) => !protectedPaths.has(image.path) && rejects.add(image.path)),
  );
  suggestions.blurryImages.forEach((image) => rejects.add(image.path));
  suggestions.closedEyes.forEach((image) => rejects.add(image.path));
  return rejects;
};

const tabCounts = (suggestions: CullingSuggestions | null): Record<Tab, number> => ({
  similar: suggestions?.similarGroups.length ?? 0,
  blurry: suggestions?.blurryImages.length ?? 0,
  closedEyes: suggestions?.closedEyes.length ?? 0,
});

export default function CullingModal({ isOpen, onClose, imagePaths, onApply }: CullingModalProps) {
  const { t } = useTranslation();
  const [isMounted, setIsMounted] = useState(false);
  const [show, setShow] = useState(false);
  const thumbnails = useProcessStore((s) => (isMounted ? s.thumbnails : EMPTY_THUMBNAILS));
  const [stage, setStage] = useState<'settings' | 'progress' | 'results'>('settings');
  const [progress, setProgress] = useState<CullingProgress | null>(null);
  const [suggestions, setSuggestions] = useState<CullingSuggestions | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [protectedPaths, setProtectedPaths] = useState<Set<string>>(new Set());
  const runId = useRef(0);

  const [settings, setSettings] = useState<CullingSettings>({
    groupSimilar: true,
    similarity: 'medium',
    filterBlurry: true,
    blur: 'medium',
    detectClosedEyes: false,
  });

  const [selectedRejects, setSelectedRejects] = useState<Set<string>>(new Set());
  const [action, setAction] = useState<CullAction>('reject');
  const [activeTab, setActiveTab] = useState<Tab>('similar');

  const handleClose = () => {
    if (stage === 'progress') {
      invoke(Invokes.CancelAiTask, { taskId: CULL_TASK_ID }).catch(console.error);
    }
    runId.current += 1;
    onClose();
  };
  useModalGate(isOpen, handleClose);

  const cullActions = useMemo(
    () => [
      { value: 'reject' as const, label: t('modals.culling.actionReject') },
      { value: 'rate_one' as const, label: t('modals.culling.actionRateOne') },
      { value: 'delete' as const, label: t('modals.culling.actionDelete') },
    ],
    [t],
  );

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
      setSuggestions(null);
      setError(null);
      const timer = setTimeout(() => setShow(true), 10);
      return () => clearTimeout(timer);
    }
    setShow(false);
    const timer = setTimeout(() => {
      setIsMounted(false);
      setSelectedRejects(new Set());
    }, 300);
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
    setProtectedPaths(keep);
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
      const counts = tabCounts(result);
      setSuggestions(result);
      setSelectedRejects(suggestedRejects(result, keep));
      setActiveTab((Object.keys(counts) as Array<Tab>).find((tab) => counts[tab] > 0) ?? 'similar');
      setStage('results');
    } catch (err) {
      if (run !== runId.current) return;
      setError(String(err));
      setStage('results');
    } finally {
      unlisten();
    }
  };

  const handleToggleReject = (path: string) => {
    setSelectedRejects((prev) => {
      const next = new Set(prev);
      if (!next.delete(path)) next.add(path);
      return next;
    });
  };

  const counts = tabCounts(suggestions);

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

  const renderTab = (tab: Tab, label: string) =>
    counts[tab] > 0 && (
      <button
        onClick={() => setActiveTab(tab)}
        className={clsx(
          'whitespace-nowrap py-2 px-1 border-b-2 font-medium text-sm',
          activeTab === tab
            ? 'border-accent text-accent'
            : 'border-transparent text-text-secondary hover:text-text-primary hover:border-gray-300',
        )}
      >
        {label}{' '}
        <span className="bg-bg-primary text-text-secondary rounded-full px-2 py-0.5 text-xs">{counts[tab]}</span>
      </button>
    );

  const renderTiles = (images: ImageAnalysisResult[], label: (image: ImageAnalysisResult) => string | undefined) => (
    <div className="grid grid-cols-4 md:grid-cols-5 lg:grid-cols-6 gap-2">
      {images.map((image) => (
        <CullTile
          key={image.path}
          image={image}
          thumbnail={thumbnails[image.path]}
          isRejected={selectedRejects.has(image.path)}
          label={label(image)}
          onToggle={() => handleToggleReject(image.path)}
        />
      ))}
    </div>
  );

  const renderResults = () => {
    if (error) {
      return (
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
    }

    if (!suggestions) return null;

    const failedNote = suggestions.failedPaths.length > 0 && (
      <Text variant={TextVariants.small} color={TextColors.secondary}>
        {t('modals.culling.failedNote', { count: suggestions.failedPaths.length })}
      </Text>
    );

    if (counts.similar + counts.blurry + counts.closedEyes === 0) {
      return (
        <div className="flex flex-col items-center justify-center min-h-48 gap-2">
          <CheckCircle className="w-16 h-16 text-green-500" />
          <Text variant={TextVariants.heading} className="mt-2">
            {t('modals.culling.noIssuesFound')}
          </Text>
          <Text>{t('modals.culling.noIssuesDesc')}</Text>
          {failedNote}
          <div className="mt-4">
            <Button onClick={handleClose}>{t('modals.culling.done')}</Button>
          </div>
        </div>
      );
    }

    return (
      <>
        <Text variant={TextVariants.title} className="mb-1">
          {t('modals.culling.cullingSuggestions')}
        </Text>
        <Text variant={TextVariants.small} color={TextColors.secondary} className="mb-3">
          {t('modals.culling.selectionHint')}
        </Text>
        <div className="border-b border-bg-primary mb-4">
          <nav className="-mb-px flex space-x-4" aria-label="Tabs">
            {renderTab('similar', t('modals.culling.similarGroupsTab'))}
            {renderTab('blurry', t('modals.culling.blurryImagesTab'))}
            {renderTab('closedEyes', t('modals.culling.closedEyesTab'))}
          </nav>
        </div>

        <div className="bg-bg-primary rounded-lg p-2 h-[50vh] overflow-y-auto">
          <AnimatePresence mode="wait">
            <motion.div
              key={activeTab}
              initial={{ opacity: 0, y: 10 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -10 }}
              transition={{ duration: 0.2 }}
            >
              {activeTab === 'similar' && (
                <div className="space-y-3">
                  {suggestions.similarGroups.map((group, index) => (
                    <div key={group[0].path} className="bg-surface rounded-lg p-3">
                      <Text variant={TextVariants.label} className="mb-2">
                        {t('modals.culling.groupHeader', { index: index + 1, count: group.length })}
                      </Text>
                      <div className="grid grid-cols-4 md:grid-cols-5 lg:grid-cols-6 gap-2">
                        {group.map((image, position) => (
                          <CullTile
                            key={image.path}
                            image={image}
                            thumbnail={thumbnails[image.path]}
                            isRejected={selectedRejects.has(image.path)}
                            isBest={position === 0}
                            isProtected={protectedPaths.has(image.path)}
                            label={t('modals.culling.score', { score: Math.round(image.qualityScore * 100) })}
                            onToggle={() => handleToggleReject(image.path)}
                          />
                        ))}
                      </div>
                    </div>
                  ))}
                </div>
              )}
              {activeTab === 'blurry' &&
                renderTiles(suggestions.blurryImages, (image) =>
                  t('modals.culling.sharpness', { sharpness: image.sharpness.toFixed(0) }),
                )}
              {activeTab === 'closedEyes' && renderTiles(suggestions.closedEyes, () => undefined)}
            </motion.div>
          </AnimatePresence>
        </div>

        <div className="mt-2">{failedNote}</div>

        <div className="flex justify-between items-center gap-3 mt-4">
          <div className="flex-1">
            <Dropdown
              options={cullActions}
              value={action}
              onChange={(newValue: CullAction) => setAction(newValue)}
              className="w-full"
            />
          </div>
          <div className="flex gap-3">
            <button
              className="px-4 py-2 rounded-md text-text-secondary hover:bg-card-active transition-colors"
              onClick={handleClose}
            >
              {t('modals.culling.cancel')}
            </button>
            <Button onClick={() => onApply(action, Array.from(selectedRejects))} disabled={selectedRejects.size === 0}>
              {t('modals.culling.applyButton', { count: selectedRejects.size })}
            </Button>
          </div>
        </div>
      </>
    );
  };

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
        {stage === 'results' && renderResults()}
      </div>
    </div>
  );
}
