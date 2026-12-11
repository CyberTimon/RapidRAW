import { useState, useEffect, useCallback, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
import {
  DndContext,
  DragOverlay,
  PointerSensor,
  useDraggable,
  useDroppable,
  useSensor,
  useSensors,
} from '@dnd-kit/core';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import {
  PresetImportFailure,
  PresetListType,
  usePresets,
  UserPreset,
  XmpImportResult,
} from '../../../hooks/usePresets';
import { useContextMenu } from '../../../context/ContextMenuContext';
import {
  CopyPlus,
  Edit,
  FileDown,
  FileUp,
  Folder as FolderIcon,
  FolderOpen,
  FolderPlus,
  ImageOff,
  Loader2,
  Plus,
  SortAsc,
  Trash2,
  Users,
  Layers,
  Layers2,
  Crop,
  Save,
  Wrench,
  Palette,
  Settings2,
  Star,
  Camera as CameraIcon,
  Aperture,
} from 'lucide-react';
import { motion, AnimatePresence } from 'framer-motion';
import ConfigurePresetModal from '../../modals/ConfigurePresetModal';
import CreateFolderModal from '../../modals/CreateFolderModal';
import RenameFolderModal from '../../modals/RenameFolderModal';
import Button from '../../ui/Button';
import Text from '../../ui/Text';
import PanelHeader from '../../ui/PanelHeader';
import Slider from '../../ui/Slider';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import {
  Adjustments,
  BasicAdjustment,
  Effect,
  INITIAL_ADJUSTMENTS,
  ADJUSTMENT_GROUPS,
  MaskContainer,
  getPresetMarkers,
  mergeActiveTools,
  withoutPresetMarkers,
} from '../../../utils/adjustments';
import { cameraDisplayName, getDefaultAdjustments, isSameCamera } from '../../../utils/developDefaults';
import { useSettingsStore } from '../../../store/useSettingsStore';
import type { CameraDefaults, DevelopDefaultsSettings } from '../../../types/settings';
import { hasAiSubMasks, mergeAiMaskResults, stripAiMaskResults } from '../../../utils/maskUtils';
import { Invokes } from '../../../types/invokes';
import { OPTION_SEPARATOR, type Option } from '../../../types/ui';
import { Preset } from '../../../types/editor';
import { useEditorStore } from '../../../store/useEditorStore';
import { debouncedSave, useEditorActions, useHoverPreview } from '../../../hooks/useEditorActions';
import {
  MenuEntry,
  clearPresetSource,
  editorMenu,
  routeLookPatch,
  routeSelectionLook,
  useEditorTargetId,
  useInstalledFrame,
  usePresetSource,
} from '../../../store/videoIntegration';

interface DroppableFolderItemProps {
  children: any;
  folder: any;
  isExpanded: boolean;
  onContextMenu(event: any, folder: any): void;
  onToggle(id: string): void;
}

interface DraggablePresetItemProps {
  onApply(preset: any): void;
  onHover(preset: Preset): void;
  onLeave(): void;
  onContextMenu(event: any, preset: any): void;
  preset: any;
  previewUrl?: string | null;
  isActive?: boolean;
  intensity?: number;
  onIntensityChange?: (val: number) => void;
  onDragStateChange?: (isDragging: boolean) => void;
}

interface FolderProps {
  folder: any;
}

interface FolderState {
  isOpen: boolean;
  folder: any;
}

interface ModalState {
  isOpen: boolean;
  preset: Preset | null;
}

interface PresetItemDisplayProps {
  preset: Preset;
  previewUrl?: string | null;
  isActive?: boolean;
  intensity?: number;
  onIntensityChange?: (val: number) => void;
  onDragStateChange?: (isDragging: boolean) => void;
}

interface PresetsPanelProps {
  onNavigateToCommunity(): void;
}

interface ImageLayer {
  id: string;
  url: string;
  opacity: number;
}

function PreviewImage({ src, alt }: { src: string; alt: string }) {
  const [layers, setLayers] = useState<ImageLayer[]>([]);

  useEffect(() => {
    if (!src) {
      setLayers([]);
      return;
    }

    setLayers((prev) => {
      if (prev.some((l) => l.id === src)) return prev;

      return [...prev, { id: src, url: src, opacity: 0 }];
    });
  }, [src]);

  useEffect(() => {
    const layerToFadeIn = layers.find((l) => l.opacity === 0);
    if (layerToFadeIn) {
      const frame = requestAnimationFrame(() => {
        setLayers((prev) => prev.map((l) => (l.id === layerToFadeIn.id ? { ...l, opacity: 1 } : l)));
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [layers]);

  const handleTransitionEnd = useCallback((finishedId: string) => {
    setLayers((prev) => {
      const finishedIndex = prev.findIndex((l) => l.id === finishedId);
      if (finishedIndex < 0 || prev.length <= 1) return prev;
      return prev.slice(finishedIndex);
    });
  }, []);

  return (
    <div className="absolute inset-0 w-full h-full overflow-hidden rounded-md">
      {layers.map((layer) => (
        <div
          key={layer.id}
          className="absolute inset-0 w-full h-full"
          style={{
            opacity: layer.opacity,
            transition: 'opacity 300ms ease-in-out',
          }}
          onTransitionEnd={() => handleTransitionEnd(layer.id)}
        >
          <img src={layer.url} alt={alt} className="w-full h-full object-cover rounded-md pointer-events-none" />
        </div>
      ))}
    </div>
  );
}

const LENS_BLUR_FOCUS_KEYS = [
  Effect.LensBlurMinDepth,
  Effect.LensBlurMaxDepth,
  Effect.LensBlurMinFade,
  Effect.LensBlurMaxFade,
];
const AUTO_TONE_KEYS = [
  BasicAdjustment.Exposure,
  BasicAdjustment.Contrast,
  BasicAdjustment.Highlights,
  BasicAdjustment.Shadows,
  BasicAdjustment.Whites,
  BasicAdjustment.Blacks,
];

const itemVariants = {
  hidden: { opacity: 0, x: -15 },
  visible: (i: number) => ({
    opacity: 1,
    x: 0,
    transition: {
      duration: 0.25,
      delay: i * 0.05,
    },
  }),
  exit: { opacity: 0, x: -15, transition: { duration: 0.2 } },
};

const evaluateCurveY = (curve: Array<{ x: number; y: number }>, targetX: number): number => {
  const len = curve.length;
  if (len === 1) return curve[0].y;
  if (targetX <= curve[0].x) return curve[0].y;
  if (targetX >= curve[len - 1].x) return curve[len - 1].y;

  for (let i = 0; i < len - 1; i++) {
    const p2 = curve[i + 1];
    if (targetX <= p2.x) {
      const p1 = curve[i];
      const range = p2.x - p1.x;
      return range === 0 ? p1.y : p1.y + ((targetX - p1.x) / range) * (p2.y - p1.y);
    }
  }
  return targetX;
};

const presetPatch = (preset: Preset): Partial<Adjustments> => {
  const presetAdjustments = withoutPresetMarkers(preset.adjustments);
  const presetMasks = presetAdjustments.masks || [];
  return {
    ...presetAdjustments,
    ...(hasAiSubMasks(presetMasks) ? { masks: stripAiMaskResults(presetMasks) } : {}),
  };
};

const applyPresetAdjustments = (adjustments: Adjustments, preset: Preset): Adjustments => ({
  ...adjustments,
  ...presetPatch(preset),
});

const mixAdjustments = (presetObj: any, intensity: number, initialObj: any = INITIAL_ADJUSTMENTS): any => {
  const fraction = intensity / 100;

  if (fraction === 1) return { ...presetObj };

  const result: any = {};
  const keys = Object.keys(presetObj);

  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    const presetVal = presetObj[key];
    const initialVal = initialObj[key] !== undefined ? initialObj[key] : (INITIAL_ADJUSTMENTS as any)[key];

    if (fraction === 0) {
      result[key] = initialVal;
    } else if (typeof presetVal === 'number') {
      result[key] = typeof initialVal === 'number' ? initialVal + (presetVal - initialVal) * fraction : presetVal;
    } else if (Array.isArray(presetVal)) {
      if (!Array.isArray(initialVal)) {
        result[key] = fraction > 0 ? presetVal : initialVal;
        continue;
      }

      if (presetVal.length > 0 && presetVal[0].x !== undefined && presetVal[0].y !== undefined) {
        const xVals: number[] = [];
        let p1 = 0,
          p2 = 0;
        const len1 = initialVal.length,
          len2 = presetVal.length;

        while (p1 < len1 && p2 < len2) {
          const x1 = initialVal[p1].x,
            x2 = presetVal[p2].x;
          if (x1 < x2) {
            xVals.push(x1);
            p1++;
          } else if (x1 > x2) {
            xVals.push(x2);
            p2++;
          } else {
            xVals.push(x1);
            p1++;
            p2++;
          }
        }
        while (p1 < len1) xVals.push(initialVal[p1++].x);
        while (p2 < len2) xVals.push(presetVal[p2++].x);

        const newCurve = new Array(xVals.length);

        for (let j = 0; j < xVals.length; j++) {
          const x = xVals[j];
          const yInit = evaluateCurveY(initialVal, x);
          const yPreset = evaluateCurveY(presetVal, x);
          const yInterp = yInit + (yPreset - yInit) * fraction;

          newCurve[j] = {
            x,
            y: yInterp < 0 ? 0 : yInterp > 255 ? 255 : yInterp,
          };
        }
        result[key] = newCurve;
      } else {
        result[key] = fraction > 0 ? presetVal : initialVal;
      }
    } else if (presetVal !== null && typeof presetVal === 'object') {
      result[key] = mixAdjustments(presetVal, intensity, initialVal || {});
    } else {
      result[key] = fraction > 0 ? presetVal : initialVal;
    }
  }
  return result;
};

function PresetItemDisplay({
  preset,
  previewUrl,
  isActive,
  intensity,
  onIntensityChange,
  onDragStateChange,
}: PresetItemDisplayProps) {
  const { t } = useTranslation();
  const geometryKeys = ADJUSTMENT_GROUPS.geometry.flatMap((g) => g.keys);

  const supportsMasks = preset.includeMasks ?? (preset.adjustments?.masks && preset.adjustments.masks.length > 0);
  const supportsGeometry =
    preset.includeCropTransform ?? geometryKeys.some((key) => preset.adjustments?.[key] !== undefined);
  const isTool = preset.presetType === 'tool';
  const developDefaults = useSettingsStore((state) => state.appSettings?.developDefaults);
  const defaultForLabel = useMemo(() => {
    const labels: string[] = [];
    if (developDefaults?.presetId === preset.id) labels.push(t('editor.presets.defaultForAllCameras'));
    for (const rule of developDefaults?.cameras ?? []) {
      if (rule.presetId === preset.id) {
        labels.push(t('editor.presets.defaultForCamera', { camera: cameraDisplayName(rule) }));
      }
    }
    return labels.length > 0 ? labels.join(', ') : null;
  }, [developDefaults, preset.id, t]);
  const tooltipContent = useMemo(() => {
    const features = [];
    if (supportsMasks) features.push(t('editor.presets.supports.masks'));
    if (supportsGeometry) features.push(t('editor.presets.supports.cropTransform'));

    if (features.length === 0) return undefined;
    return t('editor.presets.supports.label', { features: features.join(' + ') });
  }, [supportsMasks, supportsGeometry, t]);

  return (
    <div className="flex flex-col p-2 rounded-lg bg-surface cursor-grabbing">
      <div className="flex items-center gap-3">
        <div
          className="w-20 h-14 bg-bg-tertiary rounded-md flex items-center justify-center shrink-0 relative overflow-hidden"
          data-tooltip={tooltipContent}
        >
          {previewUrl ? (
            <PreviewImage src={previewUrl} alt={`${preset.name} preview`} />
          ) : previewUrl === null ? (
            <ImageOff size={20} className="text-text-secondary" />
          ) : (
            <Loader2 size={20} className="animate-spin text-text-secondary" />
          )}

          {(supportsMasks || supportsGeometry) && (
            <>
              <div className="absolute top-0 right-0 w-1/2 h-1/2 bg-linear-to-bl from-black/30 via-black/0 to-transparent pointer-events-none z-0" />

              <div className="absolute top-1 right-1 bg-primary rounded-full px-1.5 py-0.5 flex items-center gap-1.5 backdrop-blur-xs shadow-xs z-10 pointer-events-none">
                {supportsMasks && <Layers size={11} className="text-white" />}
                {supportsGeometry && <Crop size={11} className="text-white" />}
              </div>
            </>
          )}
        </div>

        <div className="grow min-w-0 flex flex-col justify-center">
          <div className="flex items-center gap-1.5 min-w-0">
            <Text color={TextColors.primary} weight={TextWeights.medium} className="truncate">
              {preset.name}
            </Text>
            {defaultForLabel && (
              <span className="shrink-0 text-accent" data-tooltip={defaultForLabel}>
                <Star size={12} fill="currentColor" />
              </span>
            )}
          </div>
          <div className="flex items-center gap-1.5 mt-0.5">
            {isTool ? (
              <Wrench size={12} className="text-text-secondary" />
            ) : (
              <Palette size={12} className="text-text-secondary" />
            )}
            <Text
              variant={TextVariants.small}
              color={TextColors.secondary}
              className="text-[10px] uppercase tracking-wider"
            >
              {isTool ? t('editor.presets.types.tool') : t('editor.presets.types.style')}
            </Text>
          </div>
        </div>
      </div>

      <AnimatePresence initial={false}>
        {isActive && onIntensityChange && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.25, ease: 'easeInOut' }}
            className="w-full cursor-auto overflow-hidden"
            onClick={(e: any) => e.stopPropagation()}
            onPointerDown={(e: any) => e.stopPropagation()}
          >
            <div className="mt-3 px-1 pb-1">
              <Slider
                min={0}
                max={200}
                defaultValue={100}
                value={intensity ?? 100}
                onChange={(e: any) => onIntensityChange(Number(e.target.value))}
                onDragStateChange={onDragStateChange}
                label={t('editor.presets.amount')}
                step={1}
              />
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

function FolderItemDisplay({ folder }: FolderProps) {
  return (
    <div className="flex items-center gap-2 p-2 rounded-lg bg-surface cursor-grabbing w-full">
      <div className="p-1">
        <FolderIcon size={18} />
      </div>
      <Text color={TextColors.primary} weight={TextWeights.medium} className="grow truncate select-none">
        {folder.name}
      </Text>
      <Text as="span" weight={TextWeights.medium} className="ml-auto pr-1">
        {folder.children?.length || 0}
      </Text>
    </div>
  );
}

function DraggablePresetItem({
  preset,
  onApply,
  onHover,
  onLeave,
  onContextMenu,
  previewUrl,
  isActive,
  intensity,
  onIntensityChange,
  onDragStateChange,
}: DraggablePresetItemProps) {
  const {
    attributes,
    listeners,
    setNodeRef: setDraggableNodeRef,
    isDragging,
  } = useDraggable({
    id: preset.id,
    data: { type: PresetListType.Preset, preset },
  });

  const { setNodeRef: setDroppableNodeRef, isOver } = useDroppable({
    data: { type: PresetListType.Preset, preset },
    id: preset.id,
  });

  const setCombinedRef = useCallback(
    (node: any) => {
      setDraggableNodeRef(node);
      setDroppableNodeRef(node);
    },
    [setDraggableNodeRef, setDroppableNodeRef],
  );

  const style = {
    borderRadius: '10px',
    opacity: isDragging ? 0.4 : 1,
    outline: isOver ? '2px solid var(--color-primary)' : '2px solid transparent',
    outlineOffset: '-2px',
    touchAction: 'none',
  };

  return (
    <div
      onClick={() => onApply(preset)}
      onMouseEnter={() => onHover(preset)}
      onMouseLeave={onLeave}
      onContextMenu={(e: any) => onContextMenu(e, { preset })}
      ref={setCombinedRef}
      style={style}
    >
      <motion.div
        {...listeners}
        {...attributes}
        className="cursor-grab"
        whileTap={{ scale: isActive ? 1 : 0.98 }}
        transition={{ type: 'spring', stiffness: 400, damping: 17 }}
      >
        <PresetItemDisplay
          preset={preset}
          previewUrl={previewUrl}
          isActive={isActive}
          intensity={intensity}
          onIntensityChange={onIntensityChange}
          onDragStateChange={onDragStateChange}
        />
      </motion.div>
    </div>
  );
}

function DroppableFolderItem({ folder, onContextMenu, children, onToggle, isExpanded }: DroppableFolderItemProps) {
  const {
    attributes,
    listeners,
    setNodeRef: setDraggableNodeRef,
    isDragging,
  } = useDraggable({
    data: { type: PresetListType.Folder, folder },
    id: folder.id,
  });

  const { setNodeRef: setDroppableNodeRef, isOver } = useDroppable({
    data: { type: PresetListType.Folder, folder },
    id: folder.id,
  });

  const style = {
    opacity: isDragging ? 0.4 : 1,
    touchAction: 'none',
  };

  const hasChildren = folder.children && folder.children.length > 0;

  return (
    <div
      className={`rounded-lg transition-colors ${isOver ? 'bg-surface-hover' : ''}`}
      ref={setDroppableNodeRef}
      style={style}
    >
      <div
        className="flex items-center gap-2 p-2 rounded-lg bg-surface cursor-pointer"
        onContextMenu={(e: any) => onContextMenu(e, { folder })}
      >
        <div className="p-1 cursor-grab" ref={setDraggableNodeRef} {...listeners} {...attributes}>
          {isExpanded ? (
            <FolderOpen
              className="text-primary"
              onClick={(e: any) => {
                e.stopPropagation();
                onToggle(folder.id);
              }}
              size={18}
            />
          ) : (
            <FolderIcon
              className="text-text-secondary"
              onClick={(e: any) => {
                e.stopPropagation();
                onToggle(folder.id);
              }}
              size={18}
            />
          )}
        </div>
        <Text
          color={TextColors.primary}
          weight={TextWeights.medium}
          className="grow truncate select-none"
          onClick={() => onToggle(folder.id)}
        >
          {folder.name}
        </Text>
        <Text as="span" variant={TextVariants.small} color={TextColors.secondary} className="ml-auto pr-1">
          {folder.children?.length || 0}
        </Text>
      </div>
      <AnimatePresence>
        {isExpanded && hasChildren && (
          <motion.div
            animate={{ height: 'auto', opacity: 1 }}
            className="ml-4 pl-2 border-l-[1.5px] border-border-color/50 space-y-2 overflow-hidden pt-2"
            exit={{ height: 0, opacity: 0 }}
            initial={{ height: 0, opacity: 0 }}
          >
            {children}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

function RootDroppableArea({
  children,
  onContextMenu,
}: {
  children: React.ReactNode;
  onContextMenu: (e: any) => void;
}) {
  const { setNodeRef, isOver } = useDroppable({ id: 'root' });

  return (
    <div
      className={`grow overflow-y-auto p-3 space-y-2 rounded-lg transition-colors ${isOver ? 'bg-surface-hover' : ''}`}
      onContextMenu={onContextMenu}
      ref={setNodeRef}
    >
      {children}
    </div>
  );
}

export default function PresetsPanel({ onNavigateToCommunity }: PresetsPanelProps) {
  const { t } = useTranslation();
  const selectedImage = useEditorStore((s) => s.selectedImage);
  const adjustments = useEditorStore((s) => s.adjustments);
  const editorTarget = useEditorTargetId();
  const previewKey = selectedImage ? `${selectedImage.path}#${editorTarget ?? ''}` : null;
  const installedFrame = useInstalledFrame();
  const previewSource = previewKey && installedFrame !== null ? `${previewKey}@${installedFrame}` : previewKey;
  const presetSource = usePresetSource((s) => s.source);
  const setEditor = useEditorStore((s) => s.setEditor);
  const osPlatform = useSettingsStore((s) => s.osPlatform);
  const { setAdjustments } = useEditorActions();
  const hoverPreview = useHoverPreview();

  const {
    addFolder,
    addPreset,
    configurePreset,
    deleteItem,
    duplicatePreset,
    exportPresetsToFile,
    importPresetsFromFiles,
    importXmpPresets,
    isLoading,
    movePreset,
    overwritePreset,
    presets,
    renameItem,
    reorderItems,
    sortAllPresetsAlphabetically,
  } = usePresets(presetSource ?? adjustments);
  const { showContextMenu } = useContextMenu();
  const [previews, setPreviews] = useState<Record<string, string | null>>({});
  const [configureModalState, setConfigureModalState] = useState<ModalState>({ isOpen: false, preset: null });
  const [isAddFolderModalOpen, setIsAddFolderModalOpen] = useState(false);
  const [renameFolderState, setRenameFolderState] = useState<FolderState>({ isOpen: false, folder: null });
  const [expandedFolders, setExpandedFolders] = useState(new Set<string>());
  const [activeItem, setActiveItem] = useState<any>(null);
  const [folderPreviewsGenerated, setFolderPreviewsGenerated] = useState<Set<string>>(new Set());
  const [deletingItemId, setDeletingItemId] = useState<string | null>(null);

  const [activePresetId, setActivePresetId] = useState<string | null>(null);
  const [presetIntensity, setPresetIntensity] = useState<number>(100);
  const [baseAdjustments, setBaseAdjustments] = useState<Adjustments | null>(null);

  const previewsRef = useRef(previews);
  previewsRef.current = previews;
  const expandedFoldersRef = useRef(expandedFolders);
  expandedFoldersRef.current = expandedFolders;
  const previewQueue = useRef<Array<any>>([]);
  const isProcessingQueue = useRef(false);
  const previewKeyRef = useRef<string | null>(previewSource);
  const targetKeyRef = useRef<string | null>(previewKey);
  const hiddenPresetMasks = useRef<Array<MaskContainer> | null>(null);
  const appliedPresetRef = useRef<string | null>(null);
  const autoToneRef = useRef<{ presetId: string; values: Partial<Adjustments> } | null>(null);

  useEffect(() => {
    if (presetSource) setConfigureModalState({ isOpen: true, preset: null });
  }, [presetSource]);

  const closeConfigureModal = () => {
    setConfigureModalState({ isOpen: false, preset: null });
    clearPresetSource();
  };

  const handleDragStateChange = useCallback(
    (isDragging: boolean) => {
      setEditor({ isSliderDragging: isDragging });
    },
    [setEditor],
  );

  useEffect(() => {
    const allPresetIds = new Set();
    presets.forEach((item: UserPreset) => {
      if (item.preset) {
        allPresetIds.add(item.preset.id);
      } else if (item.folder) {
        item.folder.children.forEach((p: Preset) => allPresetIds.add(p.id));
      }
    });

    const currentPreviews = previewsRef.current;
    const previewsToDelete = Object.keys(currentPreviews).filter((id) => !allPresetIds.has(id));

    if (previewsToDelete.length > 0) {
      setPreviews((prev) => {
        const newPreviews = { ...prev };
        previewsToDelete.forEach((id) => {
          const url = newPreviews[id];
          if (url && url.startsWith('blob:')) {
            URL.revokeObjectURL(url);
          }
          delete newPreviews[id];
        });
        return newPreviews;
      });
    }
  }, [presets]);

  useEffect(() => {
    return () => {
      Object.values(previewsRef.current).forEach((url) => {
        if (url && url.startsWith('blob:')) {
          URL.revokeObjectURL(url);
        }
      });
      previewQueue.current = [];
      isProcessingQueue.current = false;
    };
  }, []);

  const sensors = useSensors(
    useSensor(PointerSensor, {
      activationConstraint: {
        distance: 10,
      },
    }),
  );

  const allItemsMap = useMemo(() => {
    const map = new Map();
    presets.forEach((item: any) => {
      if (item.preset) {
        map.set(item.preset.id, { type: PresetListType.Preset, data: item.preset });
      } else if (item.folder) {
        map.set(item.folder.id, { type: PresetListType.Folder, data: item.folder });
        item.folder.children.forEach((p: any) => map.set(p.id, { type: PresetListType.Preset, data: p }));
      }
    });
    return map;
  }, [presets]);

  const itemParentMap = useMemo(() => {
    const map = new Map();
    presets.forEach((item: UserPreset) => {
      if (item.preset) {
        map.set(item.preset.id, null);
      } else if (item.folder) {
        map.set(item.folder.id, null);
        item.folder.children.forEach((p: UserPreset) => {
          if (!item?.folder) {
            return;
          }
          map.set(p.id, item.folder.id);
        });
      }
    });
    return map;
  }, [presets]);

  const processPreviewQueue = useCallback(async () => {
    if (isProcessingQueue.current || previewQueue.current.length === 0) {
      return;
    }

    isProcessingQueue.current = true;

    while (previewQueue.current.length > 0) {
      const itemPath = previewKeyRef.current;

      const item = previewQueue.current.shift();
      if (!item) break;
      const { preset, folderId } = item;

      if (folderId && !expandedFoldersRef.current.has(folderId)) {
        continue;
      }

      if (previewsRef.current[preset.id] !== undefined) {
        continue;
      }

      try {
        const fullPresetAdjustments = { ...INITIAL_ADJUSTMENTS, ...preset.adjustments };
        const imageData: Uint8Array = await invoke(Invokes.GeneratePresetPreview, {
          jsAdjustments: fullPresetAdjustments,
        });

        if (itemPath !== previewKeyRef.current) {
          continue;
        }

        const blob = new Blob([new Uint8Array(imageData)], { type: 'image/jpeg' });
        const url = URL.createObjectURL(blob);
        setPreviews((prev: Record<string, string | null>) => {
          const oldUrl = prev[preset.id];
          if (oldUrl && oldUrl.startsWith('blob:')) {
            URL.revokeObjectURL(oldUrl);
          }
          return { ...prev, [preset.id]: url };
        });
      } catch (error) {
        const errStr = String(error);
        if (errStr.includes('No original image loaded') || errStr.includes('cancelled')) {
          if (itemPath !== previewKeyRef.current) {
            continue;
          }
          previewQueue.current = [];
          break;
        }

        console.error(`Failed to generate preview for preset ${preset.name}:`, error);
        if (itemPath === previewKeyRef.current) {
          setPreviews((prev: Record<string, string | null>) => ({ ...prev, [preset.id]: null }));
        }
      }
    }

    isProcessingQueue.current = false;
  }, []);

  const enqueuePreviews = useCallback(
    (presetsToGenerate: Array<UserPreset>, folderId: string | null = null) => {
      const newItems = presetsToGenerate
        .filter((p: any) => previewsRef.current[p?.id] === undefined)
        .map((p: UserPreset) => ({ preset: p, folderId }));
      if (newItems.length > 0) {
        previewQueue.current.push(...newItems);
        processPreviewQueue();
      }
    },
    [processPreviewQueue],
  );

  const toggleFolder = (folderId: string) => {
    setExpandedFolders((prev: Set<string>) => {
      const newSet = new Set(prev);
      if (newSet.has(folderId)) {
        newSet.delete(folderId);
      } else {
        newSet.add(folderId);
        if (!folderPreviewsGenerated.has(folderId)) {
          generateFolderPreviews(folderId);
        }
      }
      return newSet;
    });
  };

  const generateSinglePreview = useCallback(
    async (preset: Preset) => {
      if (!selectedImage?.isReady || !preset) {
        return;
      }

      const pathAtStart = previewKeyRef.current;

      try {
        const fullPresetAdjustments: any = { ...INITIAL_ADJUSTMENTS, ...preset.adjustments };
        const imageData: Uint8Array = await invoke(Invokes.GeneratePresetPreview, {
          jsAdjustments: fullPresetAdjustments,
        });

        if (pathAtStart !== previewKeyRef.current) return;

        const blob = new Blob([new Uint8Array(imageData)], { type: 'image/jpeg' });
        const url = URL.createObjectURL(blob);

        setPreviews((prev: Record<string, string | null>) => {
          const oldUrl = prev[preset.id];
          if (oldUrl && oldUrl.startsWith('blob:')) {
            URL.revokeObjectURL(oldUrl);
          }
          return { ...prev, [preset.id]: url };
        });
      } catch (error) {
        const errStr = String(error);
        if (!errStr.includes('No original image loaded') && !errStr.includes('cancelled')) {
          console.error(`Failed to generate preview for preset ${preset.name}:`, error);
          if (pathAtStart === previewKeyRef.current) {
            setPreviews((prev: Record<string, string | null>) => ({ ...prev, [preset.id]: null }));
          }
        }
      }
    },
    [selectedImage?.isReady],
  );

  const generateFolderPreviews = useCallback(
    async (folderId: string) => {
      if (!selectedImage?.isReady) {
        return;
      }

      const folder = presets.find((item: any) => item.folder && item.folder.id === folderId);
      if (!folder?.folder?.children?.length) {
        return;
      }

      const presetsToGenerate = folder.folder.children.filter((p: any) => previewsRef.current[p.id] === undefined);
      if (presetsToGenerate.length > 0) {
        enqueuePreviews(presetsToGenerate, folderId);
      }
      setFolderPreviewsGenerated((prev: Set<string>) => new Set(prev).add(folderId));
    },
    [selectedImage?.isReady, presets, enqueuePreviews],
  );

  const generateRootPreviews = useCallback(async () => {
    if (!selectedImage?.isReady) {
      return;
    }

    const rootPresets = presets.filter((item: UserPreset) => item.preset).map((item) => item.preset);
    const presetsToGenerate: any = rootPresets.filter((p: any) => previewsRef.current[p.id] === undefined);

    if (presetsToGenerate.length > 0) {
      enqueuePreviews(presetsToGenerate);
    }
  }, [selectedImage?.isReady, presets, enqueuePreviews]);

  useEffect(() => {
    const isKeyChanged = previewSource !== previewKeyRef.current;

    if (isKeyChanged || !selectedImage?.isReady) {
      Object.values(previewsRef.current).forEach((url) => {
        if (url && url.startsWith('blob:')) {
          URL.revokeObjectURL(url);
        }
      });

      previewsRef.current = {};
      previewQueue.current = [];

      setPreviews({});
      setFolderPreviewsGenerated(new Set<string>());

      if (previewKey !== targetKeyRef.current || !selectedImage?.isReady) {
        setActivePresetId(null);
        setBaseAdjustments(null);
        appliedPresetRef.current = null;
        autoToneRef.current = null;
        targetKeyRef.current = previewKey;
      }

      if (isKeyChanged && previewSource) {
        previewKeyRef.current = previewSource;
      }
    }

    if (selectedImage?.isReady && presets.length > 0) {
      generateRootPreviews();
      expandedFolders.forEach((folderId: string) => {
        generateFolderPreviews(folderId);
      });
    }
  }, [
    selectedImage?.isReady,
    previewKey,
    previewSource,
    presets.length,
    generateRootPreviews,
    generateFolderPreviews,
    expandedFolders,
  ]);

  const resolvePresetAiMasks = useCallback(
    (presetMasks: Array<MaskContainer>) => {
      const path = useEditorStore.getState().selectedImage?.path;
      if (!path) return;

      debouncedSave.flush();
      invoke(Invokes.ApplyAdjustmentsToPaths, { paths: [path], adjustments: { masks: presetMasks } })
        .then(() => invoke<any>(Invokes.LoadMetadata, { path }))
        .then((meta) => {
          if (!meta?.adjustments?.masks || useEditorStore.getState().selectedImage?.path !== path) return;
          setEditor((state) => ({
            adjustments: {
              ...state.adjustments,
              masks: mergeAiMaskResults(state.adjustments.masks || [], meta.adjustments.masks),
            },
          }));
        })
        .catch((err) => console.error('Failed to resolve preset AI masks:', err));
    },
    [setEditor],
  );

  const resolvePresetImageEffects = useCallback(
    async (presetId: string, presetAdjustments: Partial<Adjustments>, autoTone: boolean, subjectFocus: boolean) => {
      const path = useEditorStore.getState().selectedImage?.path;
      if (!path) return;
      const isCurrent = () =>
        useEditorStore.getState().selectedImage?.path === path && appliedPresetRef.current === presetId;

      if (autoTone) {
        try {
          const auto: Adjustments = await invoke(Invokes.CalculateAutoAdjustments, {
            jsAdjustments: useEditorStore.getState().adjustments,
          });
          if (!isCurrent()) return;
          const tone = Object.fromEntries(
            AUTO_TONE_KEYS.filter((key) => auto[key] !== undefined).map((key) => [key, auto[key]]),
          );
          autoToneRef.current = { presetId, values: tone };
          setAdjustments((prev: Adjustments) => ({
            ...prev,
            ...tone,
            activeTools: mergeActiveTools(prev, { activeTools: { basic: true } }),
          }));
        } catch (err) {
          console.error('Failed to apply preset auto tone:', err);
        }
      }

      if (!presetAdjustments.lensBlurEnabled) return;
      let depthMap: string | null = useEditorStore.getState().adjustments.lensBlurDepthMap || null;
      if (!depthMap) {
        try {
          depthMap = await invoke<string>('generate_full_image_depth_map', {
            jsAdjustments: useEditorStore.getState().adjustments,
          });
          if (!isCurrent()) return;
          const generated = depthMap;
          setAdjustments((prev: Adjustments) => ({ ...prev, lensBlurDepthMap: generated }));
        } catch (err) {
          console.error('Failed to generate depth map for preset lens blur:', err);
          return;
        }
      }

      if (subjectFocus) {
        try {
          const focus = await invoke<Partial<Adjustments> | null>(Invokes.CalculateLensBlurFocus, {
            depthMap,
            jsAdjustments: useEditorStore.getState().adjustments,
          });
          if (!isCurrent() || !focus) return;
          setAdjustments((prev: Adjustments) => ({ ...prev, ...focus }));
        } catch (err) {
          console.error('Failed to focus preset lens blur on the subject:', err);
        }
      }
    },
    [setAdjustments],
  );

  const handlePresetHover = (preset: Preset) => {
    if (activeItem || preset.id === activePresetId) {
      hoverPreview.show(null);
      return;
    }
    hoverPreview.show((current) => applyPresetAdjustments(current, preset));
  };

  const handleApplyPreset = (preset: Preset) => {
    hoverPreview.show(null);
    hiddenPresetMasks.current = null;

    autoToneRef.current = null;
    if (routeLookPatch(presetPatch(preset))) return;

    if (activePresetId === preset.id) {
      appliedPresetRef.current = null;
      setActivePresetId(null);
      if (baseAdjustments) {
        setAdjustments(baseAdjustments);
      }
      setBaseAdjustments(null);
      return;
    }

    setBaseAdjustments(adjustments);
    setActivePresetId(preset.id);
    appliedPresetRef.current = preset.id;
    setPresetIntensity(100);

    const { autoTone, subjectFocus } = getPresetMarkers(preset.adjustments);
    const presetMasks = preset.adjustments.masks || [];
    if (hasAiSubMasks(presetMasks)) {
      resolvePresetAiMasks(presetMasks);
    }

    setAdjustments(
      (prevAdjustments: Adjustments) => applyPresetAdjustments(prevAdjustments, preset),
      `${t('editor.presets.types.preset')}: ${preset.name}`,
    );

    if (autoTone || preset.adjustments.lensBlurEnabled) {
      resolvePresetImageEffects(preset.id, preset.adjustments, !!autoTone, !!subjectFocus);
    }
  };

  const handleIntensityChange = useCallback(
    (preset: Preset, intensity: number) => {
      setPresetIntensity(intensity);
      const { subjectFocus } = getPresetMarkers(preset.adjustments);
      const { masks: presetMasks, ...presetAdjustments } = withoutPresetMarkers(preset.adjustments);
      const autoTone = autoToneRef.current?.presetId === preset.id ? autoToneRef.current.values : {};
      const mixed = mixAdjustments({ ...presetAdjustments, ...autoTone }, intensity, getDefaultAdjustments());
      if (subjectFocus) LENS_BLUR_FOCUS_KEYS.forEach((key) => delete mixed[key]);

      if (presetMasks !== undefined) {
        const currentMasks = useEditorStore.getState().adjustments.masks;
        if (intensity === 0) {
          if (currentMasks?.length) hiddenPresetMasks.current = currentMasks;
          mixed.masks = INITIAL_ADJUSTMENTS.masks;
        } else if (hiddenPresetMasks.current || !currentMasks?.length) {
          const restoredMasks = hiddenPresetMasks.current || stripAiMaskResults(presetMasks);
          hiddenPresetMasks.current = null;
          if (hasAiSubMasks(restoredMasks, true)) {
            resolvePresetAiMasks(presetMasks);
          }
          mixed.masks = restoredMasks;
        }
      }

      setAdjustments((prev: Adjustments) => ({
        ...prev,
        ...mixed,
      }));
    },
    [setAdjustments, resolvePresetAiMasks],
  );

  const handleSaveConfiguredPreset = async (
    name: string,
    includeMasks: boolean,
    includeCropTransform: boolean,
    presetType: 'tool' | 'style',
  ) => {
    if (configureModalState.preset) {
      const updated = configurePreset(
        configureModalState.preset.id,
        name,
        includeMasks,
        includeCropTransform,
        presetType,
      );
      if (updated) {
        await generateSinglePreview(updated);
      }
    } else {
      const newPreset = addPreset(name, null, includeMasks, includeCropTransform, presetType);
      if (newPreset) {
        await generateSinglePreview(newPreset);
      }
    }
    closeConfigureModal();
  };

  const handleAddFolder = (name: string) => {
    addFolder(name);
    setIsAddFolderModalOpen(false);
  };

  const handleRenameFolderSave = (newName: string) => {
    if (renameFolderState.folder) {
      renameItem(renameFolderState.folder.id, newName);
    }
    setRenameFolderState({ isOpen: false, folder: null });
  };

  const handleDeleteItem = (id: string | null, isFolder = false) => {
    setDeletingItemId(id);
    if (!id) {
      return;
    }

    setTimeout(() => {
      deleteItem(id);
      if (isFolder) {
        setExpandedFolders((prev: Set<string>) => {
          const newSet = new Set(prev);
          newSet.delete(id);
          return newSet;
        });
        setFolderPreviewsGenerated((prev: Set<string>) => {
          const newSet = new Set(prev);
          newSet.delete(id);
          return newSet;
        });
      }
    }, 300);
  };

  const handleDragStart = (event: any) => {
    hoverPreview.show(null);
    setActiveItem(allItemsMap.get(event.active.id) ?? null);
  };

  const handleDragEnd = (event: any) => {
    const { active, over } = event;
    setActiveItem(null);

    const activeId = active.id;
    const activeParentId = itemParentMap.get(activeId);
    const activeType = active.data.current?.type;

    if (!over) {
      if (activeParentId !== null) {
        movePreset(activeId, null, null);
      }
      return;
    }

    if (active.id === over.id) {
      return;
    }

    const overId = over.id;
    const overParentId = itemParentMap.get(overId);
    const overType = over.data.current?.type;

    const targetFolderId = overType === PresetListType.Folder ? overId : overParentId;

    if (activeType === PresetListType.Preset && targetFolderId) {
      if (activeParentId !== targetFolderId) {
        movePreset(activeId, targetFolderId);
        setExpandedFolders((prev: Set<string>) => new Set(prev).add(targetFolderId));
        if (!folderPreviewsGenerated.has(targetFolderId)) {
          generateFolderPreviews(targetFolderId);
        }
      } else {
        reorderItems(activeId, overId);
      }
      return;
    }

    if (activeParentId !== null && !targetFolderId) {
      movePreset(activeId, null, overId);
      return;
    }

    if (activeParentId === null && !targetFolderId) {
      reorderItems(activeId, overId);
      return;
    }
  };

  const handleImportPresets = async () => {
    try {
      const isAndroid = useSettingsStore.getState().osPlatform === 'android';
      const selectedPaths = await openDialog({
        filters: isAndroid
          ? []
          : [
              { name: t('editor.presets.dialog.allPresetFiles'), extensions: ['rrpreset', 'xmp', 'lrtemplate'] },
              { name: t('editor.presets.dialog.rapidRawPreset'), extensions: ['rrpreset'] },
              { name: t('editor.presets.dialog.legacyPreset'), extensions: ['xmp', 'lrtemplate'] },
            ],
        multiple: true,
        title: t('editor.presets.dialog.importPresetsTitle'),
      });

      if (!selectedPaths) {
        return;
      }

      const paths = Array.isArray(selectedPaths) ? selectedPaths : [selectedPaths];
      if (paths.length === 0) {
        return;
      }

      const { failures } = await importPresetsFromFiles(paths);

      setFolderPreviewsGenerated(new Set<string>());
      setPreviews({});

      failures.forEach((failure: PresetImportFailure) => {
        console.error(`Failed to import ${failure.fileName}: ${failure.error}`);
        toast.error(t('editor.presets.toasts.importFailed', { fileName: failure.fileName, error: failure.error }));
      });
    } catch (error) {
      console.error('Failed to import presets:', error);
    }
  };

  const reportXmpImport = (result: XmpImportResult) => {
    setFolderPreviewsGenerated(new Set<string>());
    setPreviews({});
    toast.success(t('editor.presets.toasts.lightroomImported', { count: result.imported }));
    if (result.missingProfiles.length > 0) {
      toast.warn(t('editor.presets.toasts.lightroomMissingProfiles', { profiles: result.missingProfiles.join(', ') }));
    }
    result.failures.forEach((failure: PresetImportFailure) => {
      console.error(`Failed to import ${failure.fileName}: ${failure.error}`);
      toast.error(t('editor.presets.toasts.importFailed', { fileName: failure.fileName, error: failure.error }));
    });
  };

  const handleImportXmpPresets = async () => {
    try {
      const installed = await importXmpPresets();
      if (installed) {
        reportXmpImport(installed);
        return;
      }
      toast.info(t('editor.presets.toasts.lightroomNotFound'));
      const folder = await openDialog({ directory: true, title: t('editor.presets.dialog.lightroomFolderTitle') });
      if (!folder || Array.isArray(folder)) return;
      const picked = await importXmpPresets([folder]);
      if (picked) {
        reportXmpImport(picked);
      } else {
        toast.error(t('editor.presets.toasts.lightroomNoPresetsInFolder'));
      }
    } catch (error) {
      toast.error(t('editor.presets.toasts.lightroomFailed', { error: String(error) }));
    }
  };

  const handleExport = async (item: UserPreset) => {
    const isFolder = !!item.folder;
    const name = isFolder ? item.folder?.name : item.preset?.name;
    const itemsToExport = [item];

    try {
      const filePath = await saveDialog({
        defaultPath: `${name}.rrpreset`.replace(/[<>:"/\\|?*]/g, '_'),
        filters: [{ name: t('editor.presets.dialog.presetFile'), extensions: ['rrpreset'] }],
        title: t('editor.presets.dialog.exportTitle', {
          type: isFolder ? t('editor.presets.types.folder') : t('editor.presets.types.preset'),
        }),
      });

      if (filePath) {
        await exportPresetsToFile(itemsToExport, filePath);
      }
    } catch (error) {
      console.error(`Failed to export ${isFolder ? PresetListType.Folder : PresetListType.Preset}:`, error);
    }
  };

  const handleExportAllPresets = async () => {
    if (presets.length === 0) {
      return;
    }
    try {
      const filePath = await saveDialog({
        defaultPath: 'all_presets.rrpreset',
        filters: [{ name: t('editor.presets.dialog.presetFile'), extensions: ['rrpreset'] }],
        title: t('editor.presets.dialog.exportAllTitle'),
      });

      if (filePath) {
        await exportPresetsToFile(presets, filePath);
      }
    } catch (error) {
      console.error('Failed to export all presets:', error);
    }
  };

  const defaultPresetOptions = (presetId: string | undefined): Option[] => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (!presetId || !appSettings) return [];
    const developDefaults: DevelopDefaultsSettings = appSettings.developDefaults ?? {};
    const saveDefaults = (patch: Partial<DevelopDefaultsSettings>) =>
      handleSettingsChange({ ...appSettings, developDefaults: { ...developDefaults, ...patch } });

    const isAllCamerasDefault = developDefaults.presetId === presetId;
    const options: Option[] = [
      {
        icon: Star,
        label: isAllCamerasDefault
          ? t('editor.presets.menu.unsetDefaultAllCameras')
          : t('editor.presets.menu.setDefaultAllCameras'),
        onClick: () => saveDefaults({ presetId: isAllCamerasDefault ? null : presetId }),
      },
    ];

    const camera = useEditorStore.getState().imageDefaults?.camera;
    if (camera) {
      const rules = developDefaults.cameras ?? [];
      const ruleIndex = rules.findIndex((rule) => isSameCamera(rule, camera));
      const rule: CameraDefaults | undefined = rules[ruleIndex];
      const isCameraDefault = rule?.presetId === presetId;
      const name = cameraDisplayName(camera);
      options.push({
        icon: CameraIcon,
        label: isCameraDefault
          ? t('editor.presets.menu.unsetDefaultForCamera', { camera: name })
          : t('editor.presets.menu.setDefaultForCamera', { camera: name }),
        onClick: () => {
          let cameras: CameraDefaults[];
          if (!rule) {
            cameras = [...rules, { ...camera, presetId }];
          } else if (isCameraDefault) {
            cameras = rules.filter((_, i) => i !== ruleIndex);
          } else {
            cameras = rules.map((r, i) => (i === ruleIndex ? { ...r, presetId } : r));
          }
          saveDefaults({ cameras });
        },
      });
    }
    return options;
  };

  const handleContextMenu = (event: any, item: UserPreset) => {
    event.preventDefault();
    event.stopPropagation();

    const isFolder = !!item.folder;
    const data = isFolder ? item.folder : item.preset;

    let options: Array<MenuEntry>;
    if (isFolder) {
      options = [
        {
          icon: Edit,
          label: t('editor.presets.menu.renameFolder'),
          onClick: () => setRenameFolderState({ isOpen: true, folder: data }),
        },
        {
          icon: FileDown,
          label: t('editor.presets.menu.exportFolder'),
          onClick: () => handleExport(item),
        },
        { type: OPTION_SEPARATOR },
        {
          icon: Trash2,
          isDestructive: true,
          label: t('editor.presets.menu.deleteFolder'),
          onClick: () => handleDeleteItem(data?.id ?? null, true),
        },
      ];
    } else {
      options = [
        {
          projectOnly: true,
          icon: Layers2,
          label: t('video.presets.applyToSelection'),
          onClick: () => routeSelectionLook(presetPatch(data as Preset)),
        },
        { projectOnly: true, type: OPTION_SEPARATOR },
        {
          icon: Save,
          label: t('editor.presets.menu.overwrite'),
          onClick: async () => {
            const updated = overwritePreset(data?.id ?? null);
            if (updated) {
              await generateSinglePreview(updated);
            }
          },
        },
        {
          icon: Settings2,
          label: t('editor.presets.menu.configurePreset'),
          onClick: () => setConfigureModalState({ isOpen: true, preset: data as Preset }),
        },
        { type: OPTION_SEPARATOR },
        ...defaultPresetOptions(data?.id),
        { type: OPTION_SEPARATOR },
        {
          icon: CopyPlus,
          label: t('editor.presets.menu.duplicatePreset'),
          onClick: async () => {
            const duplicated = duplicatePreset(data?.id ?? null);
            if (duplicated) {
              await generateSinglePreview(duplicated);
            }
          },
        },
        {
          icon: FileDown,
          label: t('editor.presets.menu.exportPreset'),
          onClick: () => handleExport(item),
        },
        { type: OPTION_SEPARATOR },
        {
          icon: Trash2,
          isDestructive: true,
          label: t('editor.presets.menu.deletePreset'),
          onClick: () => handleDeleteItem(data?.id ?? null, false),
        },
      ];
    }

    showContextMenu(event.clientX, event.clientY, editorMenu(options));
  };

  const handleBackgroundContextMenu = (event: any) => {
    if (!event.currentTarget.contains(event.target)) {
      return;
    }
    event.preventDefault();
    const options = [
      {
        icon: Plus,
        label: t('editor.presets.menu.newPreset'),
        onClick: () => setConfigureModalState({ isOpen: true, preset: null }),
      },
      {
        icon: FolderPlus,
        label: t('editor.presets.menu.newFolder'),
        onClick: () => setIsAddFolderModalOpen(true),
      },
      { type: OPTION_SEPARATOR },
      {
        disabled: presets.length === 0,
        icon: SortAsc,
        label: t('editor.presets.menu.sortAll'),
        onClick: sortAllPresetsAlphabetically,
      },
    ];
    showContextMenu(event.clientX, event.clientY, options);
  };

  const folders = useMemo(() => presets.filter((item: UserPreset) => item.folder), [presets]);
  const rootPresets = useMemo(() => presets.filter((item: UserPreset) => item.preset), [presets]);

  return (
    <DndContext id="presets-panel-dnd" sensors={sensors} onDragStart={handleDragStart} onDragEnd={handleDragEnd}>
      <div className="flex flex-col h-full">
        <PanelHeader title={t('editor.presets.title')}>
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            onClick={onNavigateToCommunity}
            data-tooltip={t('editor.presets.tooltips.explore')}
          >
            <Users size={18} />
          </button>
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            disabled={isLoading}
            onClick={handleImportPresets}
            data-tooltip={t('editor.presets.tooltips.import')}
          >
            <FileUp size={18} />
          </button>
          {osPlatform !== 'android' && (
            <button
              className="p-2 rounded-full hover:bg-surface transition-colors"
              disabled={isLoading}
              onClick={handleImportXmpPresets}
              data-tooltip={t('editor.presets.tooltips.importLightroom')}
            >
              <Aperture size={18} />
            </button>
          )}
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            disabled={presets.length === 0 || isLoading}
            onClick={handleExportAllPresets}
            data-tooltip={t('editor.presets.tooltips.export')}
          >
            <FileDown size={18} />
          </button>
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            disabled={isLoading}
            onClick={() => setConfigureModalState({ isOpen: true, preset: null })}
            data-tooltip={t('editor.presets.tooltips.saveNew')}
          >
            <Plus size={18} />
          </button>
        </PanelHeader>

        <RootDroppableArea onContextMenu={handleBackgroundContextMenu}>
          {!selectedImage ? (
            <div className="flex items-center justify-center h-full">
              <Text
                variant={TextVariants.heading}
                color={TextColors.secondary}
                weight={TextWeights.normal}
                className="text-center"
              >
                {t('editor.ai.noImageSelected')}
              </Text>
            </div>
          ) : isLoading && presets.length === 0 ? (
            <Text
              as="div"
              variant={TextVariants.heading}
              color={TextColors.secondary}
              weight={TextWeights.normal}
              className="text-center mt-4"
            >
              <Loader2 size={14} className="animate-spin inline-block mr-2" /> {t('editor.presets.status.loading')}
            </Text>
          ) : !isLoading && presets.length === 0 ? (
            <div className="text-center text-text-secondary flex flex-col items-center gap-4 pt-4">
              <Text className="max-w-xs">{t('editor.presets.status.empty')}</Text>
              <Button variant="secondary" onClick={onNavigateToCommunity}>
                <Users size={16} className="mr-2" />
                {t('editor.presets.status.getCommunity')}
              </Button>
            </div>
          ) : (
            <>
              <AnimatePresence>
                {folders
                  .filter((item: UserPreset) => item.folder?.id !== deletingItemId)
                  .map((item: UserPreset, index: number) => (
                    <motion.div
                      animate="visible"
                      custom={index}
                      exit="exit"
                      initial="hidden"
                      key={item.folder?.id}
                      layout="position"
                      variants={itemVariants}
                    >
                      <DroppableFolderItem
                        folder={item.folder}
                        isExpanded={item.folder?.id ? expandedFolders.has(item.folder?.id) : false}
                        onContextMenu={(e: any) => handleContextMenu(e, item)}
                        onToggle={toggleFolder}
                      >
                        <AnimatePresence>
                          {item.folder?.children
                            .filter((preset: Preset) => preset.id !== deletingItemId)
                            .map((preset: Preset) => (
                              <motion.div
                                exit={{ opacity: 0, x: -15, transition: { duration: 0.2 } }}
                                key={preset.id}
                                layout="position"
                              >
                                <DraggablePresetItem
                                  onApply={handleApplyPreset}
                                  onHover={handlePresetHover}
                                  onLeave={hoverPreview.leave}
                                  onContextMenu={(e: any) => handleContextMenu(e, { preset })}
                                  preset={preset}
                                  previewUrl={previews[preset.id]}
                                  isActive={preset.id === activePresetId}
                                  intensity={preset.id === activePresetId ? presetIntensity : 100}
                                  onIntensityChange={(val) => handleIntensityChange(preset, val)}
                                  onDragStateChange={handleDragStateChange}
                                />
                              </motion.div>
                            ))}
                        </AnimatePresence>
                      </DroppableFolderItem>
                    </motion.div>
                  ))}
              </AnimatePresence>
              <AnimatePresence>
                {rootPresets
                  .filter((item: UserPreset) => item.preset?.id !== deletingItemId)
                  .map((item: UserPreset, index: number) => (
                    <motion.div
                      animate="visible"
                      custom={folders.length + index}
                      exit="exit"
                      initial="hidden"
                      key={item.preset?.id}
                      layout="position"
                      variants={itemVariants}
                    >
                      <DraggablePresetItem
                        onApply={handleApplyPreset}
                        onHover={handlePresetHover}
                        onLeave={hoverPreview.leave}
                        onContextMenu={(e: any) => handleContextMenu(e, item)}
                        preset={item.preset}
                        previewUrl={item.preset?.id ? previews[item.preset.id] : undefined}
                        isActive={item.preset?.id === activePresetId}
                        intensity={item.preset?.id === activePresetId ? presetIntensity : 100}
                        onIntensityChange={(val) => handleIntensityChange(item.preset as Preset, val)}
                      />
                    </motion.div>
                  ))}
              </AnimatePresence>
            </>
          )}
        </RootDroppableArea>

        <ConfigurePresetModal
          isOpen={configureModalState.isOpen}
          initialPreset={configureModalState.preset}
          onClose={closeConfigureModal}
          onSave={handleSaveConfiguredPreset}
        />
        <CreateFolderModal
          isOpen={isAddFolderModalOpen}
          onClose={() => setIsAddFolderModalOpen(false)}
          onSave={handleAddFolder}
        />
        <RenameFolderModal
          currentName={renameFolderState.folder?.name}
          isOpen={renameFolderState.isOpen}
          onClose={() => setRenameFolderState({ isOpen: false, folder: null })}
          onSave={handleRenameFolderSave}
        />
      </div>
      <DragOverlay>
        {activeItem ? (
          activeItem.type === 'preset' ? (
            <PresetItemDisplay preset={activeItem.data} previewUrl={previews[activeItem.data.id]} />
          ) : (
            <FolderItemDisplay folder={activeItem.data} />
          )
        ) : null}
      </DragOverlay>
    </DndContext>
  );
}
