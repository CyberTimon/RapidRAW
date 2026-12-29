import { type ChangeEvent, useState, useEffect, useRef, useCallback, useMemo } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { v4 as uuidv4 } from 'uuid';
import clsx from 'clsx';
import { motion, AnimatePresence } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import {
  DndContext,
  DragOverlay,
  PointerSensor,
  useDraggable,
  useDroppable,
  useSensor,
  useSensors,
  DragEndEvent,
  DragStartEvent,
  pointerWithin,
} from '@dnd-kit/core';
import {
  ChartArea,
  Circle,
  ClipboardPaste,
  Copy,
  Eye,
  EyeOff,
  FileEdit,
  FolderOpen,
  Folder as FolderIcon,
  LayoutList,
  Loader2,
  Minus,
  Plus,
  PlusSquare,
  RotateCcw,
  Scissors,
  Send,
  Trash2,
  SwatchBook,
  SquaresIntersect,
  X,
} from 'lucide-react';

import CollapsibleSection from '../../ui/CollapsibleSection';
import Switch from '../../ui/Switch';
import Slider from '../../ui/Slider';
import SegmentedControl from '../../ui/SegmentedControl';
import Input from '../../ui/Input';
import Button from '../../ui/Button';
import AdjustmentSection from '../../adjustments/AdjustmentSection';
import { HeaderToggleButton } from '../../adjustments/Color';
import ConnectedWaveform from '../editor/ConnectedWaveform';
import Resizer from '../../ui/Resizer';
import PanelHeader from '../../ui/PanelHeader';
import { DepthRangePicker } from '../../adjustments/DepthRangePicker';
import DepthScope from '../../adjustments/depthScope/DepthScope';
import AdjustmentSectionsSubMenu from './AdjustmentSectionsSubMenu';
import FacePartsIllustration from './FacePartsIllustration';

import {
  MASK_BASIC_TYPES,
  MASK_RANGE_TYPES,
  MASK_AI_TYPES,
  ALL_MASK_TYPES,
  FACE_PARTS,
  MASK_ICON_MAP,
  NewMaskDropZone,
} from './Masks';
import { Mask, MaskType, SubMask, SubMaskMode, ToolType } from '../../../types/masks';
import { formatMaskTypeName, getSubMaskName, getMaskTypeName } from '../../../utils/maskNames';
import {
  Adjustments,
  INITIAL_MASK_ADJUSTMENTS,
  INITIAL_MASK_CONTAINER,
  MaskContainer,
  ADJUSTMENT_SECTIONS,
  getActiveTools,
  getVisibleAdjustmentSections,
  isToolActive,
  mergeActiveTools,
  setToolActive,
  toggleToolActive,
} from '../../../utils/adjustments';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { OPTION_SEPARATOR, Orientation, Panel } from '../../../types/ui';
import {
  BRUSH_MODES,
  changeBrushMode,
  createSubMask,
  initialDrawParameters,
  matchBrushFrame,
  MAX_BRUSH_SIZE,
} from '../../../utils/maskUtils';
import { usePresets } from '../../../hooks/usePresets';
import Text from '../../ui/Text';
import { TEXT_COLOR_KEYS, TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useEditorStore } from '../../../store/useEditorStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useBrushModes, useMaskCutout, useMaskTypes } from '../../../store/videoIntegration';
import ToolTile, { ToolTileOverlay } from '../../ui/ToolTile';
import { useProcessStore } from '../../../store/useProcessStore';
import AiModelDownloadNotice from '../../ui/AiModelDownloadNotice';
import { useAiMasking } from '../../../hooks/useAiMasking';
import { useEditorActions } from '../../../hooks/useEditorActions';
import { isPanelVisible, releaseEscapeHandler, usableActivePanel, useUIStore } from '../../../store/useUIStore';
import { useWaveformControls } from '../../../hooks/useWaveformControls';
import { useShortcut } from '../../../hooks/useShortcuts';
import MaskTrackingControls, { MaskCutoutControls } from '../../video/MaskTracking';
import LookSliderKeyframes from '../../video/inspector/LookSliderKeyframes';
import type { ParseKeys } from 'i18next';

interface DragData {
  type: 'Container' | 'SubMask' | 'Creation';
  item?: MaskContainer | SubMask;
  maskType?: Mask;
  parentId?: string;
}

const FACE_MASK_DELAY_MS = 500;

const SUB_MASK_CONFIG: Record<Mask, any> = {
  [Mask.Radial]: {
    parameters: [{ key: 'feather', min: 0, max: 100, step: 1, multiplier: 100, defaultValue: 50 }],
  },
  [Mask.Brush]: { showBrushTools: true },
  [Mask.Flow]: {
    showBrushTools: true,
    parameters: [{ key: 'flow', min: 0, max: 100, step: 1, defaultValue: 10 }],
  },
  [Mask.MatchBrush]: {
    showBrushTools: true,
    parameters: [{ key: 'tolerance', min: 1, max: 100, step: 1, defaultValue: 30 }],
  },
  [Mask.Linear]: { parameters: [] },
  [Mask.Rectangle]: {
    parameters: [
      { key: 'roundness', min: 0, max: 100, step: 1, multiplier: 100, defaultValue: 0 },
      { key: 'feather', min: 0, max: 100, step: 1, multiplier: 100, defaultValue: 10 },
    ],
  },
  [Mask.Pen]: {
    parameters: [{ key: 'feather', min: 0, max: 100, step: 1, multiplier: 100, defaultValue: 2 }],
  },
  [Mask.Color]: {
    parameters: [
      { key: 'tolerance', min: 1, max: 100, step: 1, defaultValue: 20 },
      { key: 'grow', min: -100, max: 100, step: 1, defaultValue: 0 },
      { key: 'feather', min: 0, max: 100, step: 1, defaultValue: 35 },
    ],
  },
  [Mask.Luminance]: {
    parameters: [
      { key: 'tolerance', min: 1, max: 100, step: 1, defaultValue: 20 },
      { key: 'grow', min: -100, max: 100, step: 1, defaultValue: 0 },
      { key: 'feather', min: 0, max: 100, step: 1, defaultValue: 35 },
    ],
  },
  [Mask.All]: { parameters: [] },
  [Mask.AiDepth]: {
    parameters: [{ key: 'feather', min: 0, max: 100, step: 1, defaultValue: 15 }],
  },
  [Mask.AiSubject]: {
    parameters: [
      { key: 'grow', min: -100, max: 100, step: 1, defaultValue: 0 },
      { key: 'feather', min: 0, max: 100, step: 1, defaultValue: 0 },
    ],
  },
  [Mask.AiForeground]: {
    parameters: [
      { key: 'grow', min: -100, max: 100, step: 1, defaultValue: 0 },
      { key: 'feather', min: 0, max: 100, step: 1, defaultValue: 0 },
    ],
  },
  [Mask.AiSky]: {
    parameters: [
      { key: 'grow', min: -100, max: 100, step: 1, defaultValue: 0 },
      { key: 'feather', min: 0, max: 100, step: 1, defaultValue: 0 },
    ],
  },
  [Mask.AiText]: {
    parameters: [
      { key: 'grow', min: -100, max: 100, step: 1, defaultValue: 0 },
      { key: 'feather', min: 0, max: 100, step: 1, defaultValue: 0 },
    ],
  },
  [Mask.AiFace]: {
    parameters: [
      { key: 'grow', min: -100, max: 100, step: 1, defaultValue: 0 },
      { key: 'feather', min: 0, max: 100, step: 1, defaultValue: 0 },
    ],
  },
  [Mask.QuickEraser]: { parameters: [] },
  [Mask.Clone]: {},
  [Mask.Heal]: {},
  [Mask.Liquify]: {},
  [Mask.Retouch]: {},
};

const BrushTools = ({
  settings,
  onSettingsChange,
  onDragStateChange,
}: {
  settings: any;
  onSettingsChange: any;
  onDragStateChange?: (isDragging: boolean) => void;
}) => {
  const { t } = useTranslation();

  return (
    <div>
      <Slider
        defaultValue={100}
        label={t('editor.masks.brush.size')}
        max={MAX_BRUSH_SIZE}
        min={1}
        onChange={(e: any) => onSettingsChange((s: any) => ({ ...s, size: Number(e.target.value) }))}
        step={1}
        value={settings.size}
        fillOrigin="min"
        onDragStateChange={onDragStateChange}
      />
      <Slider
        defaultValue={50}
        label={t('editor.masks.brush.feather')}
        max={100}
        min={0}
        onChange={(e: any) => onSettingsChange((s: any) => ({ ...s, feather: Number(e.target.value) }))}
        step={1}
        value={settings.feather}
        fillOrigin="min"
        onDragStateChange={onDragStateChange}
      />
      <SegmentedControl
        className="mt-2"
        options={[
          { id: ToolType.Brush, label: t('editor.masks.brush.brush') },
          { id: ToolType.Eraser, label: t('editor.masks.brush.eraser') },
        ]}
        value={settings.tool}
        onChange={(tool) => onSettingsChange((s: any) => ({ ...s, tool }))}
      />
    </div>
  );
};

const BrushMode = ({
  subMask,
  updateSubMask,
}: {
  subMask: SubMask;
  updateSubMask: (id: string, data: Partial<SubMask>) => void;
}) => {
  const { t } = useTranslation();
  const available = useBrushModes(BRUSH_MODES);
  const modes = [
    { id: Mask.Brush, label: t('editor.masks.brush.normal'), tooltip: t('editor.masks.brush.normalTooltip') },
    { id: Mask.Flow, label: t('editor.masks.brush.flow'), tooltip: t('editor.masks.brush.flowTooltip') },
    { id: Mask.MatchBrush, label: t('editor.masks.brush.smart'), tooltip: t('editor.masks.brush.smartTooltip') },
  ].filter((mode) => available.includes(mode.id));

  const switchMode = (type: Mask) => {
    if (type === subMask.type) return;
    updateSubMask(subMask.id, changeBrushMode(subMask, type, useEditorStore.getState().adjustments));
  };

  return (
    <div className="mb-2">
      <Text variant={TextVariants.label} className="mb-2 block select-none">
        {t('editor.masks.brush.mode')}
      </Text>
      <SegmentedControl options={modes} value={subMask.type} onChange={switchMode} />
    </div>
  );
};

function MasksListRoot({ children, onClick }: { children: React.ReactNode; onClick: () => void }) {
  const { setNodeRef, isOver } = useDroppable({ id: 'mask-list-root' });

  return (
    <motion.div
      key="masks-list-container"
      ref={setNodeRef}
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      transition={{ duration: 0.2 }}
      className={`flex-col transition-colors ${isOver ? 'bg-surface' : ''}`}
      onClick={onClick}
    >
      {children}
    </motion.div>
  );
}

export default function MasksPanel() {
  const { t } = useTranslation();
  const { setAdjustments } = useEditorActions();
  const isAiFree = useSettingsStore((s) => s.appSettings?.aiProvider === 'ai-free');
  const {
    ai: aiMaskTypes,
    basic: basicMaskTypes,
    range: rangeMaskTypes,
  } = useMaskTypes(isAiFree ? [] : MASK_AI_TYPES, MASK_BASIC_TYPES, MASK_RANGE_TYPES);
  const {
    handleGenerateAiDepthMask,
    handleGenerateAiForegroundMask,
    handleGenerateAiSkyMask,
    handleGenerateAiTextMask,
    handleGenerateAiFaceMask,
    handleCancelAiTask,
  } = useAiMasking();

  const { setCustomEscapeHandler, isMasking, isAdjustmentsPanelVisible } = useUIStore(
    useShallow((state) => ({
      setCustomEscapeHandler: state.setCustomEscapeHandler,
      isMasking: usableActivePanel(state) === Panel.Masks,
      isAdjustmentsPanelVisible: isPanelVisible(state, Panel.Adjustments),
    })),
  );

  const { appSettings, theme } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      theme: state.theme,
    })),
  );

  const activeAiTasks = useProcessStore((state) => state.activeAiTasks);

  const {
    activeMaskContainerId,
    activeMaskId,
    adjustments,
    brushSettings,
    copiedMask,
    selectedImage,
    isMaskOverlayHidden,
    isWaveformVisible,
    waveformHeight,
    setEditor,
  } = useEditorStore(
    useShallow((state) => ({
      activeMaskContainerId: state.activeMaskContainerId,
      activeMaskId: state.activeMaskId,
      adjustments: state.adjustments,
      brushSettings: state.brushSettings,
      copiedMask: state.copiedMask,
      selectedImage: state.selectedImage,
      isMaskOverlayHidden: state.isMaskOverlayHidden,
      isWaveformVisible: state.isWaveformVisible,
      waveformHeight: state.waveformHeight,
      setEditor: state.setEditor,
    })),
  );

  const { isResizingWaveform, onToggleWaveform, setActiveWaveformChannel, handleWaveformResize } =
    useWaveformControls();
  const analyticsShortcut = useShortcut(isAdjustmentsPanelVisible ? null : 'toggle_analytics');
  const maskOverlayShortcut = useShortcut('toggle_mask_overlay');

  const setBrushSettings = useCallback(
    (updater: any) => {
      setEditor((state) => ({ brushSettings: typeof updater === 'function' ? updater(state.brushSettings) : updater }));
    },
    [setEditor],
  );
  const selectBrushToolForNewMask = useCallback(() => {
    setEditor((state) => ({
      brushSettings: {
        ...(state.brushSettings ?? { size: 100, feather: 50, tool: ToolType.Brush }),
        tool: ToolType.Brush,
      },
    }));
  }, [setEditor]);

  const setCopiedMask = useCallback((mask: MaskContainer) => setEditor({ copiedMask: mask }), [setEditor]);
  const setIsMaskControlHovered = useCallback(
    (hovered: boolean) => setEditor({ isMaskControlHovered: hovered }),
    [setEditor],
  );
  const onDragStateChange = useCallback(
    (isDragging: boolean) => setEditor({ isSliderDragging: isDragging }),
    [setEditor],
  );
  const onShapeDragStateChange = useCallback(
    (isDragging: boolean) => setEditor({ isSliderDragging: isDragging, isMaskShapeDragging: isDragging }),
    [setEditor],
  );
  const onSelectContainer = useCallback((id: string | null) => setEditor({ activeMaskContainerId: id }), [setEditor]);
  const onSelectMask = useCallback((id: string | null) => setEditor({ activeMaskId: id }), [setEditor]);

  const [expandedContainers, setExpandedContainers] = useState<Set<string>>(() => {
    const activeId = useEditorStore.getState().activeMaskContainerId;
    return new Set(activeId ? [activeId] : []);
  });
  const [activeDragItem, setActiveDragItem] = useState<DragData | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [tempName, setTempName] = useState('');
  const [copiedSubMask, setCopiedSubMask] = useState<SubMask | null>(null);
  const [collapsibleState, setCollapsibleState] = useState<any>({
    basic: true,
    curves: false,
    color: false,
    details: false,
    effects: false,
  });
  const [copiedSectionAdjustments, setCopiedSectionAdjustments] = useState<any | null>(null);
  const [isSettingsSectionOpen, setSettingsSectionOpen] = useState(true);
  const [isSettingsPanelEverOpened, setIsSettingsPanelEverOpened] = useState(false);
  const hasPerformedInitialSelection = useRef(false);
  const [pendingAction, setPendingAction] = useState<(() => void) | null>(null);

  const { showContextMenu } = useContextMenu();
  const { presets } = usePresets(adjustments);

  const activeContainer = adjustments.masks?.find((m) => m.id === activeMaskContainerId);
  const activeSubMaskData = activeContainer?.subMasks?.find((sm) => sm.id === activeMaskId);

  useEffect(() => {
    if (activeMaskContainerId) {
      const containerExists = adjustments.masks?.some((m) => m.id === activeMaskContainerId);
      if (!containerExists) {
        onSelectContainer(null);
        onSelectMask(null);
      }
    }
  }, [adjustments.masks, activeMaskContainerId, onSelectContainer, onSelectMask]);

  useEffect(() => {
    if (!hasPerformedInitialSelection.current && !activeMaskContainerId && adjustments.masks?.length > 0) {
      const lastMask = adjustments.masks[adjustments.masks.length - 1];
      if (lastMask) {
        onSelectContainer(lastMask.id);
        onSelectMask(null);
      }
    }

    if (activeMaskContainerId) {
      const shouldAutoExpand = !hasPerformedInitialSelection.current || activeMaskId;

      if (shouldAutoExpand) {
        setExpandedContainers((prev) => {
          if (prev.has(activeMaskContainerId)) {
            return prev;
          }
          return new Set(prev).add(activeMaskContainerId);
        });
      }

      hasPerformedInitialSelection.current = true;
    }

    if (activeMaskContainerId || adjustments.masks?.length > 0) {
      setIsSettingsPanelEverOpened(true);
    }
  }, [activeMaskContainerId, activeMaskId, adjustments.masks, onSelectContainer, onSelectMask]);

  useEffect(() => {
    const handler = () => {
      if (renamingId) {
        setRenamingId(null);
        setTempName('');
      } else if (activeMaskId) onSelectMask(null);
      else if (activeMaskContainerId) onSelectContainer(null);
    };
    if ((isMasking && activeMaskContainerId) || renamingId) setCustomEscapeHandler(handler);
    return () => releaseEscapeHandler(handler);
  }, [
    isMasking,
    activeMaskContainerId,
    activeMaskId,
    renamingId,
    onSelectContainer,
    onSelectMask,
    setCustomEscapeHandler,
  ]);

  const handleDeselect = () => {
    onSelectContainer(null);
    onSelectMask(null);
  };

  const handleToggleExpand = (id: string) => {
    setExpandedContainers((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const handleResetAllMasks = () => {
    adjustments.masks?.forEach((m) => {
      m.subMasks.forEach((sm) => {
        if (activeAiTasks[sm.id]) handleCancelAiTask(sm.id);
      });
    });
    handleDeselect();
    setAdjustments((prev: any) => ({ ...prev, masks: [] }));
  };

  const createMaskLogic = (type: Mask, mode: SubMaskMode = SubMaskMode.Additive) => {
    if (!selectedImage) return createSubMask(type, {} as any, mode);
    const subMask = createSubMask(type, selectedImage, mode);

    const steps = adjustments?.orientationSteps || 0;
    const isRotated = steps === 1 || steps === 3;
    const imgW = isRotated ? selectedImage.height || 1000 : selectedImage.width || 1000;
    const imgH = isRotated ? selectedImage.width || 1000 : selectedImage.height || 1000;

    if (type === Mask.Linear && subMask.parameters) {
      subMask.parameters.range = Math.min(imgW, imgH) * 0.1;
    }

    const drawn = initialDrawParameters(type);
    if (drawn) {
      subMask.parameters = { ...subMask.parameters, ...drawn };
    } else if (type === Mask.Color || type === Mask.Luminance) {
      subMask.parameters = {
        ...subMask.parameters,
        isInitialDraw: true,
        targetX: -10000,
        targetY: -10000,
        tolerance: 20,
        feather: 35,
      };
    }

    if (type === Mask.MatchBrush) Object.assign(subMask.parameters, matchBrushFrame(adjustments));

    if (type === Mask.AiDepth) {
      if (!subMask.parameters) subMask.parameters = {};
      subMask.parameters.minDepth = 20;
      subMask.parameters.maxDepth = 80;
      subMask.parameters.minFade = 15;
      subMask.parameters.maxFade = 15;
      subMask.parameters.uniformRange = true;
      subMask.parameters.feather = 10;
    }
    return subMask;
  };

  const handleAddMaskContainer = (type: Mask) => {
    const subMask = createMaskLogic(type);
    const count = (adjustments.masks?.length || 0) + 1;
    const newContainer = {
      ...INITIAL_MASK_CONTAINER,
      id: uuidv4(),
      name: t('editor.masks.patches.maskName', { count }),
      subMasks: [subMask],
    };
    setAdjustments((prev: Adjustments) => ({ ...prev, masks: [...(prev.masks || []), newContainer] }));
    onSelectContainer(newContainer.id);
    onSelectMask(subMask.id);
    setExpandedContainers((prev) => new Set(prev).add(newContainer.id));
    if (BRUSH_MODES.includes(type)) selectBrushToolForNewMask();
    if (type === Mask.AiForeground) handleGenerateAiForegroundMask(subMask.id);
    else if (type === Mask.AiSky) handleGenerateAiSkyMask(subMask.id);
    else if (type === Mask.AiFace) handleGenerateAiFaceMask(subMask.id, subMask.parameters?.parts ?? []);
    else if (type === Mask.AiDepth) handleGenerateAiDepthMask(subMask.id, subMask.parameters);
  };

  const handleAddSubMask = (
    containerId: string,
    type: Mask,
    mode: SubMaskMode = SubMaskMode.Additive,
    insertIndex: number = -1,
  ) => {
    const subMask = createMaskLogic(type, mode);
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      masks: prev.masks?.map((c: MaskContainer) => {
        if (c.id === containerId) {
          const newSubMasks = [...c.subMasks];
          if (insertIndex >= 0) {
            newSubMasks.splice(insertIndex, 0, subMask);
          } else {
            newSubMasks.push(subMask);
          }
          return { ...c, subMasks: newSubMasks };
        }
        return c;
      }),
    }));
    onSelectContainer(containerId);
    onSelectMask(subMask.id);
    setExpandedContainers((prev) => new Set(prev).add(containerId));
    if (BRUSH_MODES.includes(type)) selectBrushToolForNewMask();
    if (type === Mask.AiForeground) handleGenerateAiForegroundMask(subMask.id);
    else if (type === Mask.AiSky) handleGenerateAiSkyMask(subMask.id);
    else if (type === Mask.AiFace) handleGenerateAiFaceMask(subMask.id, subMask.parameters?.parts ?? []);
    else if (type === Mask.AiDepth) handleGenerateAiDepthMask(subMask.id, subMask.parameters);
  };

  const handleGridClick = (type: Mask, forceNewMaskContainer: boolean = false) => {
    if (!forceNewMaskContainer && activeMaskContainerId) handleAddSubMask(activeMaskContainerId, type);
    else handleAddMaskContainer(type);
  };

  const handleGridRightClick = (event: React.MouseEvent, type: Mask | null) => {
    if (event.button !== 2) return;
    event.preventDefault();
    event.stopPropagation();
    if (!type) return;
    handleGridClick(type, true);
  };

  const handleAddMaskContextMenu = (event: React.MouseEvent, targetContainerId?: string | null) => {
    event.preventDefault();
    event.stopPropagation();
    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();

    const buildMenu = (types: MaskType[], mode: SubMaskMode = SubMaskMode.Additive) =>
      types.map((maskType: MaskType) => ({
        label: getMaskTypeName(maskType),
        icon: maskType.icon,
        disabled: maskType.disabled,
        onClick: () => {
          if (targetContainerId) {
            handleAddSubMask(targetContainerId, maskType.type, mode);
          } else {
            handleAddMaskContainer(maskType.type);
          }
        },
      }));

    const container = targetContainerId ? adjustments.masks?.find((m) => m.id === targetContainerId) : null;
    const hasComponents = container && container.subMasks.length > 0;

    const buildFlatMenu = (mode: SubMaskMode) => [
      ...(aiMaskTypes.length === 0 ? [] : [...buildMenu(aiMaskTypes, mode), { type: OPTION_SEPARATOR }]),
      ...buildMenu(basicMaskTypes, mode),
      { type: OPTION_SEPARATOR },
      ...buildMenu(rangeMaskTypes, mode),
    ];

    let options: any[];

    if (!targetContainerId) {
      options = buildFlatMenu(SubMaskMode.Additive);
    } else {
      options = buildFlatMenu(SubMaskMode.Additive);

      if (hasComponents) {
        options.push(
          { type: OPTION_SEPARATOR },
          {
            label: t('editor.masks.actions.subtractFromMask'),
            icon: Minus,
            submenu: buildFlatMenu(SubMaskMode.Subtractive),
          },
          {
            label: t('editor.masks.actions.intersectMaskWith'),
            icon: SquaresIntersect,
            submenu: buildFlatMenu(SubMaskMode.Intersect),
          },
        );
      }
    }

    showContextMenu(rect.left, rect.bottom + 5, options);
  };

  const updateContainer = (id: string, data: any) =>
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      masks: prev.masks.map((m) => (m.id === id ? { ...m, ...data } : m)),
    }));
  const updateSubMask = (id: string, data: any) =>
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      masks: prev.masks.map((m) =>
        m.subMasks.some((sm) => sm.id === id)
          ? { ...m, subMasks: m.subMasks.map((sm) => (sm.id === id ? { ...sm, ...data } : sm)) }
          : m,
      ),
    }));

  const handleDeleteContainer = (id: string) => {
    const container = adjustments.masks?.find((m) => m.id === id);
    if (container) {
      container.subMasks.forEach((sm: SubMask) => {
        if (activeAiTasks[sm.id]) {
          handleCancelAiTask(sm.id);
        }
      });
    }

    if (activeMaskContainerId === id) handleDeselect();
    setAdjustments((prev: Adjustments) => ({ ...prev, masks: prev.masks.filter((m) => m.id !== id) }));
  };

  const handleDeleteSubMask = (containerId: string, subMaskId: string) => {
    if (activeAiTasks[subMaskId]) {
      handleCancelAiTask(subMaskId);
    }
    if (activeMaskId === subMaskId) onSelectMask(null);
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      masks: prev.masks.map((m) =>
        m.id === containerId ? { ...m, subMasks: m.subMasks.filter((sm) => sm.id !== subMaskId) } : m,
      ),
    }));
  };

  const cloneMaskContainerData = (
    container: MaskContainer,
    options: { invert?: boolean; rename?: boolean; resetAdjustments?: boolean } = {},
  ): MaskContainer => {
    const clonedContainer = JSON.parse(JSON.stringify(container));

    clonedContainer.id = uuidv4();
    clonedContainer.invert = options.invert ? !clonedContainer.invert : clonedContainer.invert;
    clonedContainer.name =
      options.rename === false ? clonedContainer.name : t('editor.masks.patches.copyName', { name: container.name });
    clonedContainer.subMasks = clonedContainer.subMasks.map((subMask: SubMask) => ({
      ...subMask,
      id: uuidv4(),
    }));

    if (options.resetAdjustments) {
      clonedContainer.adjustments = JSON.parse(JSON.stringify(INITIAL_MASK_ADJUSTMENTS));
    }

    return clonedContainer;
  };

  const cloneSubMaskData = (subMask: SubMask, options: { invert?: boolean; rename?: boolean } = {}): SubMask => {
    const clonedSubMask = JSON.parse(JSON.stringify(subMask));

    clonedSubMask.id = uuidv4();
    clonedSubMask.invert = options.invert ? !clonedSubMask.invert : clonedSubMask.invert;
    clonedSubMask.name =
      options.rename === false
        ? clonedSubMask.name
        : t('editor.masks.patches.copyName', { name: getSubMaskName(subMask) });

    return clonedSubMask;
  };

  const copyMaskToClipboard = (container: MaskContainer) => {
    setCopiedMask(JSON.parse(JSON.stringify(container)));
  };

  const copySubMaskToClipboard = (subMask: SubMask) => {
    setCopiedSubMask(JSON.parse(JSON.stringify(subMask)));
  };

  const insertMaskContainer = (container: MaskContainer, insertIndex?: number) => {
    setAdjustments((prev: Adjustments) => {
      const newMasks = [...(prev.masks || [])];
      const targetIndex = Math.max(0, Math.min(insertIndex ?? newMasks.length, newMasks.length));

      newMasks.splice(targetIndex, 0, container);

      return { ...prev, masks: newMasks };
    });

    onSelectContainer(container.id);
    onSelectMask(null);
    setExpandedContainers((prev) => new Set(prev).add(container.id));
  };

  const insertSubMaskIntoContainer = (containerId: string, subMask: SubMask, insertIndex?: number) => {
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      masks: prev.masks.map((container) => {
        if (container.id !== containerId) {
          return container;
        }

        const newSubMasks = [...container.subMasks];
        const targetIndex = Math.max(0, Math.min(insertIndex ?? newSubMasks.length, newSubMasks.length));

        newSubMasks.splice(targetIndex, 0, subMask);

        return { ...container, subMasks: newSubMasks };
      }),
    }));

    onSelectContainer(containerId);
    onSelectMask(subMask.id);
    setExpandedContainers((prev) => new Set(prev).add(containerId));
  };

  const handleDuplicateContainer = (container: MaskContainer) => {
    const containerIndex = adjustments.masks.findIndex((mask) => mask.id === container.id);
    const duplicatedContainer = cloneMaskContainerData(container, { rename: true, resetAdjustments: true });

    insertMaskContainer(duplicatedContainer, containerIndex >= 0 ? containerIndex + 1 : undefined);
  };

  const handleDuplicateAndInvertContainer = (container: MaskContainer) => {
    const containerIndex = adjustments.masks.findIndex((mask) => mask.id === container.id);
    const duplicatedContainer = cloneMaskContainerData(container, {
      invert: true,
      rename: false,
      resetAdjustments: true,
    });
    duplicatedContainer.name = t('editor.masks.patches.invertedName', { name: container.name });

    insertMaskContainer(duplicatedContainer, containerIndex >= 0 ? containerIndex + 1 : undefined);
  };

  const handlePasteMask = (insertAfterContainerId?: string) => {
    if (!copiedMask) {
      return;
    }

    const pastedContainer = cloneMaskContainerData(copiedMask, { rename: false });
    const containerIndex = insertAfterContainerId
      ? adjustments.masks.findIndex((mask) => mask.id === insertAfterContainerId)
      : -1;

    insertMaskContainer(pastedContainer, containerIndex >= 0 ? containerIndex + 1 : undefined);
  };

  const handleDuplicateSubMask = (containerId: string, subMask: SubMask, insertIndex?: number) => {
    const duplicatedSubMask = cloneSubMaskData(subMask, { rename: true });

    insertSubMaskIntoContainer(containerId, duplicatedSubMask, insertIndex);
  };

  const handleDuplicateAndInvertSubMask = (containerId: string, subMask: SubMask) => {
    const parentContainer = adjustments.masks.find((m) => m.id === containerId);
    if (!parentContainer) return;

    const duplicatedSubMask = cloneSubMaskData(subMask, { invert: true, rename: false });
    const newContainer = cloneMaskContainerData(parentContainer, { rename: false, resetAdjustments: true });

    newContainer.name = t('editor.masks.patches.invertedName', { name: getSubMaskName(subMask) });
    newContainer.subMasks = [duplicatedSubMask];
    newContainer.invert = false;

    const parentIndex = adjustments.masks.findIndex((m) => m.id === containerId);
    insertMaskContainer(newContainer, parentIndex >= 0 ? parentIndex + 1 : undefined);
  };

  const handlePasteSubMask = (containerId: string, insertIndex?: number) => {
    if (!copiedSubMask) {
      return;
    }

    const pastedSubMask = cloneSubMaskData(copiedSubMask, { rename: false });

    insertSubMaskIntoContainer(containerId, pastedSubMask, insertIndex);
  };

  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 5 } }));

  const handleDragStart = (event: DragStartEvent) => {
    setActiveDragItem(event.active.data.current as DragData);
    if (onDragStateChange) onDragStateChange(true);
  };

  const handleDragEnd = (event: DragEndEvent) => {
    const { active, over } = event;
    const dragData = active.data.current as DragData;
    const overData = over?.data.current as DragData;

    if (dragData.type === 'Creation' && dragData.maskType) {
      const creationFn = () => {
        if (overData?.type === 'Container') {
          handleAddSubMask(overData.item!.id, dragData.maskType!);
        } else if (overData?.type === 'SubMask') {
          const container = adjustments.masks.find((m) => m.id === overData.parentId);
          if (container) {
            const targetIndex = container.subMasks.findIndex((sm) => sm.id === over?.id);
            handleAddSubMask(overData.parentId!, dragData.maskType!, SubMaskMode.Additive, targetIndex);
          }
        } else {
          handleAddMaskContainer(dragData.maskType!);
        }
      };

      if (adjustments.masks && adjustments.masks.length > 0) {
        setPendingAction(() => creationFn);
      } else {
        creationFn();
      }

      setActiveDragItem(null);
      if (onDragStateChange) onDragStateChange(false);
      return;
    }

    setActiveDragItem(null);
    if (onDragStateChange) onDragStateChange(false);

    if (dragData.type === 'Container') {
      const overId = over?.id;
      if (!overId || active.id === overId) return;

      setAdjustments((prev: Adjustments) => {
        const oldIndex = prev.masks.findIndex((m) => m.id === dragData.item!.id);
        let newIndex = -1;

        if (overId === 'mask-list-root') {
          newIndex = prev.masks.length - 1;
        } else if (overData?.type === 'Container') {
          newIndex = prev.masks.findIndex((m) => m.id === overId);
        } else if (overData?.type === 'SubMask') {
          newIndex = prev.masks.findIndex((m) => m.id === overData.parentId);
        }

        if (oldIndex !== -1 && newIndex !== -1 && oldIndex !== newIndex) {
          const newMasks = [...prev.masks];
          const [movedItem] = newMasks.splice(oldIndex, 1);
          newMasks.splice(newIndex, 0, movedItem);
          return { ...prev, masks: newMasks };
        }
        return prev;
      });
      return;
    }

    if (dragData.type === 'SubMask') {
      const sourceContainerId = dragData.parentId;
      if (!sourceContainerId) return;

      if (over?.id === 'mask-list-root' || !over) {
        setAdjustments((prev: Adjustments) => {
          const newMasks = JSON.parse(JSON.stringify(prev.masks));
          const sourceContainer = newMasks.find((m: MaskContainer) => m.id === sourceContainerId);
          if (!sourceContainer) return prev;
          const subMaskIndex = sourceContainer.subMasks.findIndex((sm: SubMask) => sm.id === dragData.item!.id);
          if (subMaskIndex === -1) return prev;
          const [movedSubMask] = sourceContainer.subMasks.splice(subMaskIndex, 1);

          const newContainer = {
            ...INITIAL_MASK_CONTAINER,
            id: uuidv4(),
            name: `Mask ${newMasks.length + 1}`,
            subMasks: [movedSubMask],
          };
          newMasks.push(newContainer);
          setTimeout(() => {
            onSelectContainer(newContainer.id);
            onSelectMask(movedSubMask.id);
            setExpandedContainers((p) => new Set(p).add(newContainer.id));
          }, 0);
          return { ...prev, masks: newMasks };
        });
        return;
      }

      if (!over) return;

      let targetContainerId: string | null = null;
      if (overData?.type === 'Container') targetContainerId = overData.item!.id;
      else if (overData?.type === 'SubMask' && overData.parentId) targetContainerId = overData.parentId;

      if (targetContainerId) {
        setAdjustments((prev: Adjustments) => {
          const newMasks = prev.masks.map((m) => ({ ...m, subMasks: [...m.subMasks] }));
          const sourceContainer = newMasks.find((m) => m.id === sourceContainerId);
          const targetContainer = newMasks.find((m) => m.id === targetContainerId);
          if (!sourceContainer || !targetContainer) return prev;

          const sourceSubMaskIndex = sourceContainer.subMasks.findIndex((sm) => sm.id === dragData.item!.id);
          if (sourceSubMaskIndex === -1) return prev;

          const [movedSubMask] = sourceContainer.subMasks.splice(sourceSubMaskIndex, 1);

          if (sourceContainerId === targetContainerId) {
            if (overData?.type === 'SubMask') {
              const overSubMaskIndex = sourceContainer.subMasks.findIndex((sm) => sm.id === over.id);
              const insertIndex = overSubMaskIndex >= 0 ? overSubMaskIndex : sourceContainer.subMasks.length;
              sourceContainer.subMasks.splice(insertIndex, 0, movedSubMask);
            } else {
              sourceContainer.subMasks.push(movedSubMask);
            }
          } else {
            if (overData?.type === 'SubMask') {
              const overSubMaskIndex = targetContainer.subMasks.findIndex((sm) => sm.id === over.id);
              const insertIndex = overSubMaskIndex >= 0 ? overSubMaskIndex : targetContainer.subMasks.length;
              targetContainer.subMasks.splice(insertIndex, 0, movedSubMask);
            } else {
              targetContainer.subMasks.push(movedSubMask);
            }
            setExpandedContainers((p) => new Set(p).add(targetContainerId!));
          }
          return { ...prev, masks: newMasks };
        });
      }
    }
  };

  const handlePanelContextMenu = (e: React.MouseEvent) => {
    e.preventDefault();

    const buildMenu = (types: MaskType[]) =>
      types.map((m) => ({
        label: getMaskTypeName(m),
        icon: m.icon,
        onClick: () => handleAddMaskContainer(m.type),
      }));

    const newMaskSubMenu = [
      ...(aiMaskTypes.length === 0 ? [] : [...buildMenu(aiMaskTypes), { type: OPTION_SEPARATOR }]),
      ...buildMenu(basicMaskTypes),
      { type: OPTION_SEPARATOR },
      ...buildMenu(rangeMaskTypes),
    ];

    showContextMenu(e.clientX, e.clientY, [
      {
        label: t('editor.masks.actions.pasteMask'),
        icon: ClipboardPaste,
        disabled: !copiedMask,
        onClick: () => handlePasteMask(),
      },
      { label: t('editor.masks.addNewMask'), icon: Plus, submenu: newMaskSubMenu },
    ]);
  };

  return (
    <DndContext
      id="masks-panel-dnd"
      sensors={sensors}
      onDragStart={handleDragStart}
      onDragEnd={handleDragEnd}
      collisionDetection={pointerWithin}
    >
      <div className="flex flex-col h-full select-none overflow-hidden" onContextMenu={handlePanelContextMenu}>
        <PanelHeader title={t('editor.masks.maskingTitle')}>
          <button
            className={clsx(
              'p-2 rounded-full transition-colors',
              isAdjustmentsPanelVisible
                ? 'opacity-50 cursor-not-allowed text-text-secondary'
                : isWaveformVisible
                  ? 'bg-surface hover:bg-card-active'
                  : 'hover:bg-surface',
            )}
            onClick={onToggleWaveform}
            disabled={isAdjustmentsPanelVisible}
            data-tooltip={
              isAdjustmentsPanelVisible
                ? t('editor.masks.toggleAnalyticsInAdjustments')
                : t('editor.masks.toggleAnalyticsTooltip')
            }
            {...analyticsShortcut}
          >
            <ChartArea size={18} />
          </button>
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            onClick={handleResetAllMasks}
            data-tooltip={t('editor.masks.resetMaskingTooltip')}
          >
            <RotateCcw size={18} />
          </button>
        </PanelHeader>

        <AnimatePresence initial={false}>
          {isWaveformVisible && !isAdjustmentsPanelVisible && selectedImage && (
            <motion.div
              initial={{ height: 0, opacity: 0 }}
              animate={{ height: waveformHeight || 256, opacity: 1 }}
              exit={{ height: 0, opacity: 0 }}
              transition={{ duration: isResizingWaveform ? 0 : 0.2, ease: 'easeOut' }}
              className="shrink-0 flex flex-col relative border-b border-surface overflow-hidden"
            >
              <div className="grow w-full h-full p-3 pb-2 min-h-0">
                <ConnectedWaveform
                  setDisplayMode={setActiveWaveformChannel}
                  setAdjustments={setAdjustments}
                  theme={theme}
                />
              </div>
              <Resizer direction={Orientation.Horizontal} onMouseDown={handleWaveformResize} />
            </motion.div>
          )}
        </AnimatePresence>

        <div className="flex-1 overflow-y-auto overflow-x-hidden flex flex-col min-h-0 p-3">
          {selectedImage ? (
            <>
              <AnimatePresence mode="wait">
                {!adjustments.masks || adjustments.masks.length === 0 ? (
                  <motion.div
                    key="empty-masks-grid"
                    initial={{ opacity: 0 }}
                    animate={{ opacity: 1 }}
                    exit={{ opacity: 0 }}
                    transition={{ duration: 0.2 }}
                    className="@container z-10 shrink-0"
                    onClick={handleDeselect}
                  >
                    {aiMaskTypes.length > 0 && (
                      <>
                        <Text variant={TextVariants.heading} className="mb-2">
                          {t('editor.masks.aiTitle', 'AI Selections')}
                        </Text>
                        <div
                          className="grid grid-cols-2 @3xs:grid-cols-3 gap-2 mb-6"
                          onClick={(e) => e.stopPropagation()}
                        >
                          {aiMaskTypes.map((maskType) => (
                            <DraggableGridItem
                              key={maskType.type}
                              maskType={maskType}
                              onClick={() => handleGridClick(maskType.type)}
                              onRightClick={(e: React.MouseEvent) => handleGridRightClick(e, maskType.type)}
                              activeMaskContainerId={activeMaskContainerId}
                            />
                          ))}
                        </div>
                      </>
                    )}
                    <Text variant={TextVariants.heading} className="mb-2">
                      {t('editor.masks.basicTitle', 'Basic Tools')}
                    </Text>
                    <div className="grid grid-cols-2 @3xs:grid-cols-3 gap-2 mb-6" onClick={(e) => e.stopPropagation()}>
                      {basicMaskTypes.map((maskType) => (
                        <DraggableGridItem
                          key={maskType.type}
                          maskType={maskType}
                          onClick={() => handleGridClick(maskType.type)}
                          onRightClick={(e: React.MouseEvent) => handleGridRightClick(e, maskType.type)}
                          activeMaskContainerId={activeMaskContainerId}
                        />
                      ))}
                    </div>
                    <Text variant={TextVariants.heading} className="mb-2">
                      {t('editor.masks.rangeTitle', 'Ranges & Global')}
                    </Text>
                    <div className="grid grid-cols-2 @3xs:grid-cols-3 gap-2" onClick={(e) => e.stopPropagation()}>
                      {rangeMaskTypes.map((maskType) => (
                        <DraggableGridItem
                          key={maskType.type}
                          maskType={maskType}
                          onClick={() => handleGridClick(maskType.type)}
                          onRightClick={(e: React.MouseEvent) => handleGridRightClick(e, maskType.type)}
                          activeMaskContainerId={activeMaskContainerId}
                        />
                      ))}
                    </div>
                  </motion.div>
                ) : (
                  <MasksListRoot onClick={handleDeselect}>
                    <div className="group flex items-center justify-between mb-2">
                      <Text variant={TextVariants.heading}>{t('editor.masks.masksTitle')}</Text>
                      <div
                        className={clsx(
                          'transition-opacity',
                          !isMaskOverlayHidden && 'opacity-0 group-hover:opacity-100',
                        )}
                        onClick={(e) => e.stopPropagation()}
                      >
                        <HeaderToggleButton
                          isActive={isMaskOverlayHidden}
                          onClick={() => setEditor({ isMaskOverlayHidden: !isMaskOverlayHidden })}
                          tooltip={t('settings.keybinds.actions.toggle_mask_overlay')}
                          shortcut={maskOverlayShortcut}
                        >
                          {isMaskOverlayHidden ? <EyeOff size={16} /> : <Eye size={16} />}
                        </HeaderToggleButton>
                      </div>
                    </div>

                    <AnimatePresence
                      initial={false}
                      mode="popLayout"
                      onExitComplete={() => {
                        if (pendingAction) {
                          pendingAction();
                          setPendingAction(null);
                        }
                      }}
                    >
                      {adjustments.masks.map((container) => (
                        <ContainerRow
                          key={container.id}
                          container={container}
                          isSelected={activeMaskContainerId === container.id && activeMaskId === null}
                          hasActiveChild={activeMaskContainerId === container.id && activeMaskId !== null}
                          isExpanded={expandedContainers.has(container.id)}
                          onToggle={() => handleToggleExpand(container.id)}
                          onSelect={() => {
                            onSelectContainer(container.id);
                            onSelectMask(null);
                          }}
                          renamingId={renamingId}
                          setRenamingId={setRenamingId}
                          tempName={tempName}
                          setTempName={setTempName}
                          updateContainer={updateContainer}
                          handleDelete={handleDeleteContainer}
                          handleDuplicate={handleDuplicateContainer}
                          handleDuplicateAndInvert={handleDuplicateAndInvertContainer}
                          handlePasteMask={handlePasteMask}
                          copyMaskToClipboard={copyMaskToClipboard}
                          copiedMask={copiedMask}
                          presets={presets}
                          setAdjustments={setAdjustments}
                          activeDragItem={activeDragItem}
                          activeMaskId={activeMaskId}
                          activeAiTasks={activeAiTasks}
                          onSelectContainer={onSelectContainer}
                          onSelectMask={onSelectMask}
                          updateSubMask={updateSubMask}
                          handleDeleteSubMask={handleDeleteSubMask}
                          handleDuplicateSubMask={handleDuplicateSubMask}
                          handleDuplicateAndInvertSubMask={handleDuplicateAndInvertSubMask}
                          handlePasteSubMask={handlePasteSubMask}
                          copySubMaskToClipboard={copySubMaskToClipboard}
                          copiedSubMask={copiedSubMask}
                          setIsMaskControlHovered={setIsMaskControlHovered}
                          onAddComponent={(e: React.MouseEvent) => handleAddMaskContextMenu(e, container.id)}
                        />
                      ))}
                    </AnimatePresence>

                    <AnimatePresence>
                      {activeDragItem?.type === 'Creation' && adjustments.masks.length > 0 && (
                        <NewMaskDropZone isOver={false} textKey="editor.masks.dropzoneText" />
                      )}
                    </AnimatePresence>

                    <Text
                      as="div"
                      weight={TextWeights.medium}
                      className="flex items-center gap-2 p-2 rounded-md transition-colors transition-opacity opacity-70 hover:opacity-100 hover:bg-card-active cursor-pointer hover:text-text-primary"
                      onClick={(e) => handleAddMaskContextMenu(e, null)}
                    >
                      <div className="p-0.5">
                        <Plus size={18} />
                      </div>
                      <span>{t('editor.masks.addNewMask')}</span>
                    </Text>
                  </MasksListRoot>
                )}
              </AnimatePresence>

              <div className="h-4 shrink-0 w-full" onClick={handleDeselect} />

              <AnimatePresence>
                {isSettingsPanelEverOpened && (
                  <motion.div
                    layout
                    initial={{ opacity: 0 }}
                    animate={{ opacity: 1 }}
                    exit={{ opacity: 0 }}
                    transition={{ duration: 0.2, ease: 'easeOut' }}
                    className="grow shrink-0"
                  >
                    <Text variant={TextVariants.heading} className="mb-2">
                      {t('editor.masks.maskAdjustmentsTitle')}
                    </Text>
                    <LookSliderKeyframes prefix={`masks.#${activeContainer?.id}.`}>
                      <SettingsPanel
                        container={activeContainer}
                        activeSubMask={activeSubMaskData || null}
                        brushSettings={brushSettings}
                        setBrushSettings={setBrushSettings}
                        updateContainer={updateContainer}
                        updateSubMask={updateSubMask}
                        setAdjustments={setAdjustments}
                        appSettings={appSettings}
                        setIsMaskControlHovered={setIsMaskControlHovered}
                        collapsibleState={collapsibleState}
                        setCollapsibleState={setCollapsibleState}
                        copiedSectionAdjustments={copiedSectionAdjustments}
                        setCopiedSectionAdjustments={setCopiedSectionAdjustments}
                        onDragStateChange={onDragStateChange}
                        onShapeDragStateChange={onShapeDragStateChange}
                        isSettingsSectionOpen={isSettingsSectionOpen}
                        setSettingsSectionOpen={setSettingsSectionOpen}
                        presets={presets}
                        handleGenerateAiTextMask={handleGenerateAiTextMask}
                        handleGenerateAiFaceMask={handleGenerateAiFaceMask}
                        handleCancelAiTask={handleCancelAiTask}
                        activeAiTasks={activeAiTasks}
                      />
                    </LookSliderKeyframes>
                  </motion.div>
                )}
              </AnimatePresence>
            </>
          ) : (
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
          )}
        </div>
      </div>

      <DragOverlay dropAnimation={{ duration: 150, easing: 'cubic-bezier(0.18, 0.67, 0.6, 1.22)' }}>
        {activeDragItem ? (
          <div className="w-(--sidebar-width,280px) pointer-events-none">
            {activeDragItem.type === 'Container' && activeDragItem.item && (
              <Text
                as="div"
                color={TextColors.primary}
                weight={TextWeights.medium}
                className="flex items-center gap-2 p-2 rounded-md bg-surface shadow-2xl opacity-90 ring-1 ring-black/10"
              >
                <FolderIcon size={18} className={TEXT_COLOR_KEYS[TextColors.secondary]} />
                <span className="flex-1 truncate">{(activeDragItem.item as MaskContainer).name}</span>
              </Text>
            )}

            {activeDragItem.type === 'SubMask' && activeDragItem.item && (
              <Text
                as="div"
                color={TextColors.primary}
                weight={TextWeights.medium}
                className="flex items-center gap-2 p-2 rounded-md bg-surface shadow-2xl opacity-90 ring-1 ring-black/10 ml-3.75"
              >
                {(() => {
                  const sm = activeDragItem.item as SubMask;
                  const Icon = MASK_ICON_MAP[sm.type] || Circle;
                  return <Icon size={16} className={`shrink-0 ml-1 ${TEXT_COLOR_KEYS[TextColors.secondary]}`} />;
                })()}
                <span className="flex-1 truncate">{getSubMaskName(activeDragItem.item as SubMask)}</span>
              </Text>
            )}

            {activeDragItem.type === 'Creation' && (
              <ToolTileOverlay
                icon={ALL_MASK_TYPES.find((m) => m.type === activeDragItem.maskType)?.icon || Circle}
                label={activeDragItem.maskType ? formatMaskTypeName(activeDragItem.maskType) : 'Mask'}
              />
            )}
          </div>
        ) : null}
      </DragOverlay>
    </DndContext>
  );
}

function DraggableGridItem({ maskType, onClick, onRightClick, activeMaskContainerId }: any) {
  const { t } = useTranslation();
  const { attributes, listeners, setNodeRef, isDragging } = useDraggable({
    id: `create-${maskType.type}`,
    data: { type: 'Creation', maskType: maskType.type },
    disabled: maskType.disabled,
  });

  const tooltip = maskType.disabled
    ? t('editor.masks.comingSoon')
    : activeMaskContainerId
      ? t('editor.masks.tooltips.addToCurrent', { name: getMaskTypeName(maskType) })
      : t('editor.masks.tooltips.createNew', { name: getMaskTypeName(maskType) });

  return (
    <ToolTile
      ref={setNodeRef}
      {...listeners}
      {...attributes}
      icon={maskType.icon}
      label={getMaskTypeName(maskType)}
      disabled={maskType.disabled}
      dragging={isDragging}
      onClick={onClick}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
      onMouseDown={(event) => {
        if (event.button !== 2) return;
        onRightClick(event);
      }}
      data-tooltip={tooltip}
    />
  );
}

function ContainerRow({
  container,
  isSelected,
  hasActiveChild,
  isExpanded,
  onToggle,
  onSelect,
  renamingId,
  setRenamingId,
  tempName,
  setTempName,
  updateContainer,
  handleDelete,
  handleDuplicate,
  handleDuplicateAndInvert,
  handlePasteMask,
  copyMaskToClipboard,
  copiedMask,
  presets,
  setAdjustments,
  activeDragItem,
  activeMaskId,
  activeAiTasks,
  onSelectContainer,
  onSelectMask,
  updateSubMask,
  handleDeleteSubMask,
  handleDuplicateSubMask,
  handleDuplicateAndInvertSubMask,
  handlePasteSubMask,
  copySubMaskToClipboard,
  copiedSubMask,
  setIsMaskControlHovered,
  onAddComponent,
}: any) {
  const { t } = useTranslation();
  const canCutout = useMaskCutout();
  const { setNodeRef: setDroppableRef, isOver } = useDroppable({
    id: container.id,
    data: { type: 'Container', item: container },
  });
  const {
    attributes,
    listeners,
    setNodeRef: setDraggableRef,
    isDragging,
  } = useDraggable({ id: container.id, data: { type: 'Container', item: container } });
  const { showContextMenu } = useContextMenu();

  const setCombinedRef = (node: HTMLElement | null) => {
    setDroppableRef(node);
    setDraggableRef(node);
  };

  const handleRenameSubmit = () => {
    if (tempName.trim()) {
      const newName = tempName.trim();
      setAdjustments((prev: any) => {
        const updatedMasks = prev.masks.map((m: any) => (m.id === container.id ? { ...m, name: newName } : m));
        return { ...prev, masks: updatedMasks };
      });
    }
    setRenamingId(null);
  };

  const onContextMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const generatePresetSubmenu = (list: any[]): any[] =>
      list
        .map((item) => {
          if (item.folder)
            return { label: item.folder.name, icon: FolderIcon, submenu: generatePresetSubmenu(item.folder.children) };
          if (item.preset || item.adjustments)
            return {
              label: item.name || item.preset.name,
              onClick: () => {
                const newAdj = { ...container.adjustments, ...(item.adjustments || item.preset.adjustments) };
                newAdj.activeTools = mergeActiveTools(
                  container.adjustments,
                  item.adjustments || item.preset.adjustments,
                );
                updateContainer(container.id, { adjustments: newAdj });
              },
            };
          return null;
        })
        .filter(Boolean);

    showContextMenu(e.clientX, e.clientY, [
      {
        label: t('editor.masks.actions.rename'),
        icon: FileEdit,
        onClick: () => {
          setRenamingId(container.id);
          setTempName(container.name);
        },
      },
      { label: t('editor.masks.actions.duplicateMask'), icon: PlusSquare, onClick: () => handleDuplicate(container) },
      {
        label: t('editor.masks.actions.duplicateAndInvertMask'),
        icon: RotateCcw,
        onClick: () => handleDuplicateAndInvert(container),
      },
      { label: t('editor.masks.actions.copyMask'), icon: Copy, onClick: () => copyMaskToClipboard(container) },
      {
        label: t('editor.masks.actions.pasteMask'),
        icon: ClipboardPaste,
        disabled: !copiedMask,
        onClick: () => handlePasteMask(container.id),
      },
      {
        label: t('editor.masks.actions.pasteMaskAdjustments'),
        icon: ClipboardPaste,
        disabled: !copiedMask,
        onClick: () => {
          if (copiedMask) {
            updateContainer(container.id, { adjustments: JSON.parse(JSON.stringify(copiedMask.adjustments)) });
          }
        },
      },
      {
        label: t('editor.masks.actions.applyPreset'),
        icon: SwatchBook,
        submenu: generatePresetSubmenu(presets).length
          ? generatePresetSubmenu(presets)
          : [{ label: t('editor.masks.actions.noPresets'), disabled: true }],
      },
      { type: OPTION_SEPARATOR },
      {
        label: t('editor.masks.actions.resetMaskAdjustments'),
        icon: RotateCcw,
        onClick: () =>
          updateContainer(container.id, { adjustments: JSON.parse(JSON.stringify(INITIAL_MASK_ADJUSTMENTS)) }),
      },
      {
        label: t('editor.masks.actions.deleteMask'),
        icon: Trash2,
        isDestructive: true,
        onClick: () => handleDelete(container.id),
      },
    ]);
  };

  const isDraggingContainer = activeDragItem?.type === 'Container';
  let borderClass = '';

  if (isOver) {
    if (isDraggingContainer) {
      borderClass = 'border-t-2 border-accent';
    } else if (
      (activeDragItem?.type === 'SubMask' && activeDragItem?.parentId !== container.id) ||
      activeDragItem?.type === 'Creation'
    ) {
      borderClass = 'bg-card-active border border-accent/50';
    }
  }

  return (
    <motion.div
      layout="position"
      initial={{ opacity: 0, height: 0 }}
      animate={{ opacity: isDragging ? 0.4 : 1, height: 'auto' }}
      exit={{ opacity: 0, scale: 0.95, transition: { duration: 0.2 } }}
      ref={setCombinedRef}
      className="overflow-hidden"
    >
      <div
        {...listeners}
        {...attributes}
        className={`flex items-center gap-2 p-2 rounded-md transition-colors group
             ${isSelected ? 'bg-surface' : 'hover:bg-card-active'}
             ${borderClass}`}
        onClick={(e) => {
          e.stopPropagation();
          onSelect();
        }}
        onContextMenu={onContextMenu}
      >
        <Text
          as="div"
          color={hasActiveChild || isExpanded ? TextColors.primary : TextColors.secondary}
          onClick={(e) => {
            e.stopPropagation();
            onToggle();
          }}
          className="p-0.5 rounded transition-colors cursor-pointer"
        >
          {isExpanded ? <FolderOpen size={18} /> : <FolderIcon size={18} />}
        </Text>
        <div
          className="flex-1 min-w-0 cursor-pointer"
          onDoubleClick={(e) => {
            e.stopPropagation();
            onToggle();
          }}
        >
          {renamingId === container.id ? (
            <input
              autoFocus
              className="bg-bg-primary text-sm w-full rounded-sm px-1 outline-hidden border border-accent"
              value={tempName}
              onChange={(e) => setTempName(e.target.value)}
              onBlur={handleRenameSubmit}
              onKeyDown={(e) => e.key === 'Enter' && handleRenameSubmit()}
              onClick={(e) => e.stopPropagation()}
            />
          ) : (
            <Text color={TextColors.primary} weight={TextWeights.medium} className="truncate select-none">
              {container.name}
            </Text>
          )}
        </div>
        {canCutout && (
          <button
            className={clsx(
              'p-1 transition-opacity',
              container.cutout
                ? 'text-accent'
                : 'opacity-0 group-hover:opacity-100 hover:text-text-primary text-text-secondary',
            )}
            data-tooltip={t('video.masks.cutoutHint')}
            onClick={(e) => {
              e.stopPropagation();
              updateContainer(container.id, { cutout: !container.cutout });
              if (!container.cutout) onSelect();
            }}
          >
            <Scissors size={16} />
          </button>
        )}
        <div className="flex opacity-0 group-hover:opacity-100 transition-opacity">
          <button
            className="p-1 hover:text-text-primary text-text-secondary"
            onMouseEnter={() => setIsMaskControlHovered(true)}
            onMouseLeave={() => setIsMaskControlHovered(false)}
            data-tooltip={container.visible ? t('editor.masks.actions.hideMask') : t('editor.masks.actions.showMask')}
            onClick={(e) => {
              e.stopPropagation();
              updateContainer(container.id, { visible: !container.visible });
            }}
          >
            {container.visible ? <Eye size={16} /> : <EyeOff size={16} />}
          </button>
          <button
            className="p-1 hover:text-red-500 text-text-secondary"
            onClick={(e) => {
              e.stopPropagation();
              handleDelete(container.id);
            }}
          >
            <Trash2 size={16} />
          </button>
        </div>
      </div>

      <AnimatePresence initial={false}>
        {isExpanded && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            className="overflow-hidden pl-2 border-l-[1.5px] border-border-color/50 ml-3.75"
            layout
          >
            <AnimatePresence mode="popLayout" initial={false}>
              {container.subMasks.map((subMask: SubMask, index: number) => (
                <SubMaskRow
                  key={subMask.id}
                  subMask={subMask}
                  index={index + 1}
                  totalCount={container.subMasks.length}
                  containerId={container.id}
                  isActive={activeMaskId === subMask.id}
                  parentVisible={container.visible}
                  activeDragItem={activeDragItem}
                  activeAiTasks={activeAiTasks}
                  onSelect={() => {
                    onSelectContainer(container.id);
                    onSelectMask(subMask.id);
                  }}
                  updateSubMask={updateSubMask}
                  handleDelete={() => handleDeleteSubMask(container.id, subMask.id)}
                  handleDuplicate={() => handleDuplicateSubMask(container.id, subMask, index + 1)}
                  handleDuplicateAndInvert={() => handleDuplicateAndInvertSubMask(container.id, subMask)}
                  handlePaste={() => handlePasteSubMask(container.id, index + 1)}
                  handleCopy={() => copySubMaskToClipboard(subMask)}
                  hasCopiedSubMask={!!copiedSubMask}
                  renamingId={renamingId}
                  setRenamingId={setRenamingId}
                  tempName={tempName}
                  setTempName={setTempName}
                  setIsMaskControlHovered={setIsMaskControlHovered}
                />
              ))}
            </AnimatePresence>

            <AnimatePresence initial={false}>
              {(isSelected || hasActiveChild || container.subMasks.length === 0) && (
                <motion.div
                  key="add-component-btn"
                  layout="position"
                  initial={{ opacity: 0, height: 0, overflow: 'hidden' }}
                  animate={{ opacity: 1, height: 'auto', overflow: 'hidden' }}
                  exit={{ opacity: 0, height: 0, overflow: 'hidden' }}
                  transition={{ duration: 0.2 }}
                >
                  <Text
                    as="div"
                    weight={TextWeights.medium}
                    className="flex items-center gap-2 p-2 rounded-md transition-colors transition-opacity opacity-70 hover:opacity-100 hover:bg-card-active cursor-pointer hover:text-text-primary"
                    onClick={(e) => {
                      e.stopPropagation();
                      onAddComponent(e);
                    }}
                  >
                    <div className="relative w-4 h-4 ml-1 shrink-0 flex items-center justify-center">
                      <Plus size={16} />
                    </div>
                    <span className="select-none">{t('editor.masks.actions.addNewComponent')}</span>
                  </Text>
                </motion.div>
              )}
            </AnimatePresence>
          </motion.div>
        )}
      </AnimatePresence>
    </motion.div>
  );
}

function SubMaskRow({
  subMask,
  index,
  totalCount,
  containerId,
  isActive,
  parentVisible,
  activeAiTasks,
  onSelect,
  updateSubMask,
  handleDelete,
  handleDuplicate,
  handleDuplicateAndInvert,
  handlePaste,
  handleCopy,
  hasCopiedSubMask,
  activeDragItem,
  renamingId,
  setRenamingId,
  tempName,
  setTempName,
  setIsMaskControlHovered,
}: any) {
  const { t } = useTranslation();
  const { attributes, listeners, setNodeRef, isDragging } = useDraggable({
    id: subMask.id,
    data: { type: 'SubMask', item: subMask, parentId: containerId },
  });
  const { setNodeRef: setDroppableRef, isOver } = useDroppable({
    id: subMask.id,
    data: { type: 'SubMask', item: subMask, parentId: containerId },
  });
  const setCombinedRef = (node: HTMLElement | null) => {
    setNodeRef(node);
    setDroppableRef(node);
  };
  const MaskIcon = MASK_ICON_MAP[subMask.type as Mask] || Circle;
  const { showContextMenu } = useContextMenu();
  const [isHovered, setIsHovered] = useState(false);
  const hoverTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const isDraggingContainer = activeDragItem?.type === 'Container';
  const isAnalyzing = Boolean(activeAiTasks?.[subMask.id]);

  const handleMouseEnter = () => {
    if (hoverTimeoutRef.current) {
      clearTimeout(hoverTimeoutRef.current);
      hoverTimeoutRef.current = null;
    }
    setIsHovered(true);
  };

  const handleMouseLeave = () => {
    hoverTimeoutRef.current = setTimeout(() => {
      setIsHovered(false);
    }, 1000);
  };

  useEffect(() => {
    return () => {
      if (hoverTimeoutRef.current) clearTimeout(hoverTimeoutRef.current);
    };
  }, []);

  const handleRenameSubmit = () => {
    if (tempName.trim()) {
      const newName = tempName.trim();
      updateSubMask(subMask.id, { name: newName });
    }
    setRenamingId(null);
  };

  const onContextMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    showContextMenu(e.clientX, e.clientY, [
      {
        label: t('editor.masks.actions.rename'),
        icon: FileEdit,
        onClick: () => {
          setRenamingId(subMask.id);
          setTempName(getSubMaskName(subMask));
        },
      },
      { label: t('editor.masks.actions.duplicateComponent'), icon: PlusSquare, onClick: handleDuplicate },
      {
        label: t('editor.masks.actions.duplicateAndInvertComponent'),
        icon: RotateCcw,
        onClick: handleDuplicateAndInvert,
      },
      { label: t('editor.masks.actions.copyComponent'), icon: Copy, onClick: handleCopy },
      {
        label: t('editor.masks.actions.pasteComponent'),
        icon: ClipboardPaste,
        disabled: !hasCopiedSubMask,
        onClick: handlePaste,
      },
      { type: OPTION_SEPARATOR },
      { label: t('editor.masks.actions.deleteComponent'), icon: Trash2, isDestructive: true, onClick: handleDelete },
    ]);
  };

  const showNumber = isHovered && totalCount > 1;

  return (
    <motion.div
      layout="position"
      initial={{ opacity: 0, x: -15 }}
      animate={{ opacity: 1, x: 0, scale: 1 }}
      exit={{ opacity: 0, x: -15, scale: 0.95, transition: { duration: 0.2 } }}
      ref={setCombinedRef}
      {...attributes}
      {...listeners}
      onMouseEnter={handleMouseEnter}
      onMouseLeave={handleMouseLeave}
      className={`flex items-center gap-2 p-2 rounded-md transition-colors group cursor-pointer
            ${isActive ? 'bg-surface' : 'hover:bg-card-active'}
            ${isOver && !isDraggingContainer ? 'border-t-2 border-accent' : ''}
            ${isDragging ? 'opacity-40 z-50' : ''}
            ${parentVisible === false ? 'opacity-50' : ''}
            ${isDraggingContainer ? 'opacity-30 pointer-events-none' : ''}
            transition-opacity duration-300`}
      onClick={(e) => {
        e.stopPropagation();
        onSelect();
      }}
      onContextMenu={onContextMenu}
    >
      <Text
        as="div"
        variant={TextVariants.small}
        weight={TextWeights.bold}
        className="relative w-4 h-4 ml-1 shrink-0 flex items-center justify-center"
      >
        <AnimatePresence mode="wait" initial={false}>
          {isAnalyzing ? (
            <motion.div
              key="analyzing"
              initial={{ opacity: 0, scale: 0.5 }}
              animate={{ opacity: 1, scale: 1 }}
              exit={{ opacity: 0, scale: 0.5 }}
              transition={{ duration: 0.15 }}
              className="absolute flex items-center justify-center"
            >
              <Loader2 size={16} className="animate-spin text-accent" />
            </motion.div>
          ) : showNumber ? (
            <motion.span
              key="number"
              initial={{ opacity: 0, scale: 0.5 }}
              animate={{ opacity: 1, scale: 1 }}
              exit={{ opacity: 0, scale: 0.5 }}
              transition={{ duration: 0.15 }}
              className="absolute"
            >
              {index}
            </motion.span>
          ) : (
            <motion.div
              key="icon"
              initial={{ opacity: 0, scale: 0.5 }}
              animate={{ opacity: 1, scale: 1 }}
              exit={{ opacity: 0, scale: 0.5 }}
              transition={{ duration: 0.15 }}
              className="absolute flex items-center justify-center"
            >
              <MaskIcon size={16} />
            </motion.div>
          )}
        </AnimatePresence>
      </Text>
      {renamingId === subMask.id ? (
        <input
          autoFocus
          className="bg-bg-primary text-sm w-full rounded px-1 outline-none border border-accent"
          value={tempName}
          onChange={(e) => setTempName(e.target.value)}
          onBlur={handleRenameSubmit}
          onKeyDown={(e) => e.key === 'Enter' && handleRenameSubmit()}
          onClick={(e) => e.stopPropagation()}
        />
      ) : (
        <Text color={TextColors.primary} className="flex-1 truncate select-none">
          {getSubMaskName(subMask)}
        </Text>
      )}
      <div className="flex opacity-0 group-hover:opacity-100 transition-opacity">
        {index > 1 && (
          <button
            className="p-1 hover:text-text-primary text-text-secondary"
            data-tooltip={
              subMask.mode === SubMaskMode.Additive
                ? t('editor.masks.actions.switchToSubtract')
                : subMask.mode === SubMaskMode.Subtractive
                  ? t('editor.masks.actions.switchToIntersect')
                  : t('editor.masks.actions.switchToAdd')
            }
            onClick={(e) => {
              e.stopPropagation();
              updateSubMask(subMask.id, {
                mode:
                  subMask.mode === SubMaskMode.Additive
                    ? SubMaskMode.Subtractive
                    : subMask.mode === SubMaskMode.Subtractive
                      ? SubMaskMode.Intersect
                      : SubMaskMode.Additive,
              });
            }}
          >
            {subMask.mode === SubMaskMode.Additive ? (
              <Plus size={16} />
            ) : subMask.mode === SubMaskMode.Subtractive ? (
              <Minus size={16} />
            ) : (
              <SquaresIntersect size={16} />
            )}
          </button>
        )}
        <button
          className="p-1 hover:text-text-primary text-text-secondary"
          data-tooltip={
            subMask.visible ? t('editor.masks.actions.hideComponent') : t('editor.masks.actions.showComponent')
          }
          onMouseEnter={() => setIsMaskControlHovered(true)}
          onMouseLeave={() => setIsMaskControlHovered(false)}
          onClick={(e) => {
            e.stopPropagation();
            updateSubMask(subMask.id, { visible: !subMask.visible });
          }}
        >
          {subMask.visible ? <Eye size={16} /> : <EyeOff size={16} />}
        </button>
        <button
          className="p-1 hover:text-red-500 text-text-secondary"
          data-tooltip={t('editor.ai.actions.deleteComponent')}
          onClick={(e) => {
            e.stopPropagation();
            handleDelete();
          }}
        >
          <Trash2 size={16} />
        </button>
      </div>
    </motion.div>
  );
}

function SettingsPanel({
  container,
  activeSubMask,
  brushSettings,
  setBrushSettings,
  updateContainer,
  updateSubMask,
  setAdjustments,
  appSettings,
  setIsMaskControlHovered,
  collapsibleState,
  setCollapsibleState,
  copiedSectionAdjustments,
  setCopiedSectionAdjustments,
  onDragStateChange,
  onShapeDragStateChange,
  isSettingsSectionOpen,
  setSettingsSectionOpen,
  presets,
  handleGenerateAiTextMask,
  handleGenerateAiFaceMask,
  handleCancelAiTask,
  activeAiTasks,
}: any) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const isActive = !!container;
  const presetButtonRef = useRef<HTMLButtonElement>(null);
  const faceMaskTimeoutRef = useRef<ReturnType<typeof setTimeout>>(undefined);
  const [textPrompt, setTextPrompt] = useState(activeSubMask?.parameters?.prompt || '');

  useEffect(() => {
    setTextPrompt(activeSubMask?.parameters?.prompt || '');
  }, [activeSubMask?.id]);

  const placeholderContainer = {
    ...INITIAL_MASK_CONTAINER,
    adjustments: INITIAL_MASK_ADJUSTMENTS,
  };
  const displayContainer = container || placeholderContainer;

  const handleApplyPresetToMask = (presetAdjustments: Partial<Adjustments>) => {
    if (!container) return;
    const currentAdjustments = container.adjustments;
    const newMaskAdjustments = {
      ...currentAdjustments,
      ...presetAdjustments,
      activeTools: mergeActiveTools(currentAdjustments, presetAdjustments),
    };
    updateContainer(container.id, { adjustments: newMaskAdjustments });
  };

  const generatePresetSubmenu = (presetList: any[]): any[] => {
    return presetList
      .map((item: any) => {
        if (item.folder) {
          return {
            label: item.folder.name,
            icon: FolderIcon,
            submenu: generatePresetSubmenu(item.folder.children),
          };
        }
        if (item.preset || item.adjustments) {
          return {
            label: item.name || item.preset.name,
            onClick: () => handleApplyPresetToMask(item.adjustments || item.preset.adjustments),
          };
        }
        return null;
      })
      .filter(Boolean);
  };

  const handlePresetSelectClick = () => {
    if (presetButtonRef.current) {
      const rect = presetButtonRef.current.getBoundingClientRect();
      const presetSubmenu = generatePresetSubmenu(presets);
      const options =
        presetSubmenu.length > 0
          ? presetSubmenu
          : [{ label: t('editor.masks.settings.noPresetsFound'), disabled: true }];
      showContextMenu(rect.left, rect.bottom + 5, options);
    }
  };

  const handleMaskPropertyChange = (key: string, value: any) => {
    if (!isActive) return;
    updateContainer(container.id, { [key]: value });
  };

  const handleSubMaskParametersChange = (changes: Record<string, number>) => {
    if (!isActive || !activeSubMask) return;
    const newParams = { ...activeSubMask.parameters, ...changes };
    updateSubMask(activeSubMask.id, { parameters: newParams });
  };

  const handleDepthRangeChange = (values: { minDepth: number; maxDepth: number; minFade: number; maxFade: number }) => {
    if (!isActive || !activeSubMask) return;

    const newParams = {
      ...activeSubMask.parameters,
      minDepth: 100 - values.maxDepth,
      maxDepth: 100 - values.minDepth,
      minFade: values.maxFade,
      maxFade: values.minFade,
    };
    updateSubMask(activeSubMask.id, { parameters: newParams });
  };

  const subMaskConfig = activeSubMask ? SUB_MASK_CONFIG[activeSubMask.type as Mask] || {} : {};
  const isAiMask =
    activeSubMask &&
    [Mask.AiSubject, Mask.AiForeground, Mask.AiSky, Mask.AiDepth, Mask.AiText, Mask.AiFace].includes(
      activeSubMask.type,
    );
  const isComponentMode = !!activeSubMask;
  const subMaskKey = isComponentMode ? `subMasks.#${activeSubMask.id}.` : '';
  const isTextMask = activeSubMask?.type === Mask.AiText;
  const isFaceMask = activeSubMask?.type === Mask.AiFace;
  const isTextMaskRunning = isTextMask && Boolean(activeAiTasks?.[activeSubMask.id]);
  const faceParts: Array<string> = activeSubMask?.parameters?.parts || [];

  const handleToggleFacePart = (part: string) => {
    if (!isActive || !isFaceMask) return;
    const subMaskId = activeSubMask.id;
    const parts = FACE_PARTS.filter((p) => (p === part ? !faceParts.includes(p) : faceParts.includes(p)));
    updateSubMask(subMaskId, {
      parameters: { ...activeSubMask.parameters, parts, ...(parts.length === 0 && { maskDataBase64: null }) },
    });
    clearTimeout(faceMaskTimeoutRef.current);
    if (parts.length > 0) {
      faceMaskTimeoutRef.current = setTimeout(() => handleGenerateAiFaceMask(subMaskId, parts), FACE_MASK_DELAY_MS);
    }
  };

  const handleGenerateTextMaskClick = () => {
    if (!isActive || !isTextMask || !textPrompt.trim()) return;
    updateSubMask(activeSubMask.id, { parameters: { ...activeSubMask.parameters, prompt: textPrompt } });
    handleGenerateAiTextMask(activeSubMask.id, textPrompt);
  };

  const containerId: string | null = container?.id ?? null;
  const setMaskContainerAdjustments = useCallback(
    (updater: any) => {
      if (!containerId) return;
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        masks: prev.masks.map((m) =>
          m.id === containerId
            ? { ...m, adjustments: typeof updater === 'function' ? updater(m.adjustments) : updater }
            : m,
        ),
      }));
    },
    [containerId, setAdjustments],
  );

  const handleToggleSection = (section: string) => {
    setCollapsibleState((prev: any) => {
      const isOpening = !prev[section];
      if (appSettings?.enableFocusMode && isOpening) {
        setSettingsSectionOpen(false);
        const newState = { ...prev };
        Object.keys(newState).forEach((key) => {
          newState[key] = false;
        });
        newState[section] = true;
        return newState;
      }
      return { ...prev, [section]: !prev[section] };
    });
  };

  const handleToggleVisibility = useCallback(
    (id: string) => {
      setMaskContainerAdjustments((cur: Adjustments) => ({
        ...cur,
        activeTools: toggleToolActive(getActiveTools(cur), id),
      }));
    },
    [setMaskContainerAdjustments],
  );

  const handleSectionContextMenu = (event: any, sectionName: string) => {
    if (!isActive) return;
    event.preventDefault();
    event.stopPropagation();

    const sectionKeys = ADJUSTMENT_SECTIONS[sectionName];
    if (!sectionKeys) return;

    const handleCopy = () => {
      const adjustmentsToCopy: Record<string, any> = {};
      for (const key of sectionKeys) {
        if (container.adjustments && container.adjustments[key] !== undefined) {
          adjustmentsToCopy[key] = JSON.parse(JSON.stringify(container.adjustments[key]));
        }
      }
      setCopiedSectionAdjustments({ section: sectionName, values: adjustmentsToCopy });
    };

    const handlePaste = () => {
      if (!copiedSectionAdjustments || copiedSectionAdjustments.section !== sectionName) return;

      setMaskContainerAdjustments((prev: any) => ({
        ...prev,
        ...copiedSectionAdjustments.values,
        activeTools: setToolActive(getActiveTools(prev), sectionName, true),
      }));
    };

    const handleReset = () => {
      const resetValues: any = {};
      for (const key of sectionKeys) {
        if (INITIAL_MASK_ADJUSTMENTS[key] !== undefined) {
          resetValues[key] = JSON.parse(JSON.stringify(INITIAL_MASK_ADJUSTMENTS[key]));
        }
      }
      setMaskContainerAdjustments((prev: any) => ({
        ...prev,
        ...resetValues,
        activeTools: setToolActive(getActiveTools(prev), sectionName, true),
      }));
    };

    const isPasteAllowed = copiedSectionAdjustments && copiedSectionAdjustments.section === sectionName;
    const sectionTitle = t(`editor.adjustments.sections.${sectionName}` as ParseKeys);

    const pasteLabel = copiedSectionAdjustments
      ? t('editor.masks.settings.pasteSectionSettings', { section: sectionTitle })
      : t('editor.masks.settings.pasteSettings');

    showContextMenu(event.clientX, event.clientY, [
      {
        icon: Copy,
        label: t('editor.masks.settings.copySectionSettings', { section: sectionTitle }),
        onClick: handleCopy,
      },
      { label: pasteLabel, icon: ClipboardPaste, onClick: handlePaste, disabled: !isPasteAllowed },
      { type: OPTION_SEPARATOR },
      {
        icon: RotateCcw,
        label: t('editor.masks.settings.resetSectionSettings', { section: sectionTitle }),
        onClick: handleReset,
      },
      { type: OPTION_SEPARATOR },
      {
        icon: LayoutList,
        label: t('editor.adjustments.actions.customizePanels'),
        submenu: [{ customComponent: AdjustmentSectionsSubMenu }],
      },
    ]);
  };

  const containerActiveTools = displayContainer.adjustments.activeTools;
  const containerSectionVisibility = displayContainer.adjustments.sectionVisibility;
  const activeTools = useMemo(
    () => getActiveTools({ activeTools: containerActiveTools, sectionVisibility: containerSectionVisibility }),
    [containerActiveTools, containerSectionVisibility],
  );
  const visibleSections = getVisibleAdjustmentSections(appSettings?.adjustmentLayout);

  return (
    <div
      className={`space-y-2 transition-opacity duration-300 ${!isActive ? 'opacity-50 pointer-events-none' : ''}`}
      onClick={(e) => e.stopPropagation()}
    >
      <MaskTrackingControls container={container} updateContainer={updateContainer} />
      <CollapsibleSection
        title={
          isComponentMode
            ? t('editor.masks.settings.componentPropertiesTitle', { name: getSubMaskName(activeSubMask) })
            : t('editor.masks.settings.maskPropertiesTitle')
        }
        isOpen={isSettingsSectionOpen}
        onToggle={() => {
          const isOpening = !isSettingsSectionOpen;
          setSettingsSectionOpen(isOpening);
          if (appSettings?.enableFocusMode && isOpening) {
            setCollapsibleState((prev: any) => {
              const newState = { ...prev };
              Object.keys(newState).forEach((key) => {
                newState[key] = false;
              });
              return newState;
            });
          }
        }}
        canToggleVisibility={false}
        isContentVisible={true}
      >
        <div className="space-y-4 pt-2">
          {isTextMask && (
            <>
              <div className="flex items-center gap-2">
                <Input
                  autoFocus={!activeSubMask.parameters?.prompt}
                  className="grow"
                  disabled={isTextMaskRunning}
                  key={activeSubMask.id}
                  onChange={(e: ChangeEvent<HTMLInputElement>) => setTextPrompt(e.target.value)}
                  onBlur={() =>
                    isActive &&
                    updateSubMask(activeSubMask.id, { parameters: { ...activeSubMask.parameters, prompt: textPrompt } })
                  }
                  onKeyDown={(e: React.KeyboardEvent<HTMLInputElement>) => {
                    if (e.key === 'Enter' && !isTextMaskRunning) handleGenerateTextMaskClick();
                  }}
                  placeholder={t('editor.masks.settings.textPromptPlaceholder')}
                  type="text"
                  value={textPrompt}
                />
              </div>

              {isTextMaskRunning ? (
                <Button
                  className="group w-full bg-red-500/15 hover:bg-red-500/25 text-red-400 border border-red-500/30 transition-colors"
                  onClick={() => handleCancelAiTask(activeSubMask.id)}
                >
                  <span className="flex items-center justify-center group-hover:hidden">
                    <Loader2 size={16} className="animate-spin mr-2" />
                    {t('editor.ai.settings.generating')}
                  </span>
                  <span className="hidden items-center justify-center group-hover:flex">
                    <X size={16} className="mr-2" />
                    {t('editor.ai.settings.cancelGeneration')}
                  </span>
                </Button>
              ) : (
                <Button className="w-full" disabled={!textPrompt.trim()} onClick={handleGenerateTextMaskClick}>
                  <Send size={16} />
                  <span className="ml-2">{t('editor.masks.settings.generateTextMask')}</span>
                </Button>
              )}
            </>
          )}

          {isFaceMask && (
            <>
              <FacePartsIllustration selected={faceParts} />

              <div className="grid grid-cols-3 gap-2">
                {FACE_PARTS.map((part) => (
                  <button
                    key={part}
                    onClick={() => handleToggleFacePart(part)}
                    className={clsx(
                      'px-1 py-2 text-xs leading-tight rounded-md transition-colors',
                      faceParts.includes(part)
                        ? 'bg-accent text-button-text'
                        : 'bg-bg-primary text-text-secondary hover:bg-card-active hover:text-text-primary',
                    )}
                  >
                    {t(`editor.masks.settings.faceParts.${part}`)}
                  </button>
                ))}
              </div>
            </>
          )}

          <Switch
            checked={!!(isComponentMode ? activeSubMask.invert : displayContainer.invert)}
            label={isComponentMode ? t('editor.masks.settings.invertComponent') : t('editor.masks.settings.invertMask')}
            onChange={(v) =>
              isComponentMode ? updateSubMask(activeSubMask.id, { invert: v }) : handleMaskPropertyChange('invert', v)
            }
          />

          {!isComponentMode && <MaskCutoutControls container={displayContainer} onChange={handleMaskPropertyChange} />}

          {!isComponentMode && (
            <div className="flex justify-between items-center">
              <Text variant={TextVariants.label} className="select-none">
                {t('editor.masks.settings.applyPreset')}
              </Text>
              <button
                ref={presetButtonRef}
                onClick={handlePresetSelectClick}
                className="text-sm text-text-primary text-right select-none cursor-pointer hover:text-accent transition-colors"
                data-tooltip={t('editor.masks.settings.selectPresetTooltip')}
              >
                {t('editor.masks.settings.select')}
              </button>
            </div>
          )}

          <Slider
            defaultValue={100}
            label={t('editor.masks.settings.opacity')}
            resetKey={`${subMaskKey}opacity`}
            max={100}
            min={0}
            value={(isComponentMode ? activeSubMask.opacity : displayContainer.opacity) ?? 100}
            onChange={(e: any) =>
              isComponentMode
                ? updateSubMask(activeSubMask.id, { opacity: Number(e.target.value) })
                : handleMaskPropertyChange('opacity', Number(e.target.value))
            }
            step={1}
            fillOrigin="min"
            onDragStateChange={onDragStateChange}
          />

          {isComponentMode && (
            <>
              {isAiMask && <AiModelDownloadNotice label={t('editor.masks.settings.aiModelDownloading')} />}

              {activeSubMask.type === Mask.AiDepth && activeSubMask.parameters?.maskDataBase64 && (
                <DepthScope
                  mapData={activeSubMask.parameters.maskDataBase64}
                  scene={{
                    kind: 'depthMask',
                    minDepth: activeSubMask.parameters?.minDepth ?? 0,
                    maxDepth: activeSubMask.parameters?.maxDepth ?? 100,
                    minFade: activeSubMask.parameters?.minFade ?? 15,
                    maxFade: activeSubMask.parameters?.maxFade ?? 15,
                  }}
                  onChange={handleSubMaskParametersChange}
                  onDragStateChange={onShapeDragStateChange}
                />
              )}

              {activeSubMask.type === Mask.AiDepth && (
                <DepthRangePicker
                  minDepth={100 - (activeSubMask.parameters?.maxDepth ?? 100)}
                  maxDepth={100 - (activeSubMask.parameters?.minDepth ?? 0)}
                  minFade={activeSubMask.parameters?.maxFade ?? 15}
                  maxFade={activeSubMask.parameters?.minFade ?? 15}
                  defaultMinDepth={20}
                  defaultMaxDepth={80}
                  defaultMinFade={15}
                  defaultMaxFade={15}
                  onChange={handleDepthRangeChange}
                  onDragStateChange={onShapeDragStateChange}
                />
              )}

              {BRUSH_MODES.includes(activeSubMask.type) && (
                <BrushMode subMask={activeSubMask} updateSubMask={updateSubMask} />
              )}

              {subMaskConfig.parameters?.map((param: any) => (
                <Slider
                  key={param.key}
                  label={
                    param.key === 'feather' && activeSubMask.type === Mask.AiDepth
                      ? t('editor.masks.params.globalFeather')
                      : t(('editor.masks.params.' + param.key) as ParseKeys)
                  }
                  min={param.min}
                  max={param.max}
                  step={param.step}
                  defaultValue={param.defaultValue}
                  resetKey={`${subMaskKey}parameters.${param.key}`}
                  liveScale={param.multiplier || 1}
                  value={(activeSubMask.parameters[param.key] || 0) * (param.multiplier || 1)}
                  onChange={(e: any) =>
                    handleSubMaskParametersChange({ [param.key]: parseFloat(e.target.value) / (param.multiplier || 1) })
                  }
                  {...(param.key !== 'grow' && { fillOrigin: 'min' })}
                  onDragStateChange={onShapeDragStateChange}
                />
              ))}

              {subMaskConfig.showBrushTools && brushSettings && (
                <BrushTools
                  settings={brushSettings}
                  onSettingsChange={setBrushSettings}
                  onDragStateChange={onDragStateChange}
                />
              )}
            </>
          )}
        </div>
      </CollapsibleSection>

      <div
        onMouseEnter={() => setIsMaskControlHovered(true)}
        onMouseLeave={() => setIsMaskControlHovered(false)}
        className="flex flex-col gap-2"
      >
        <LookSliderKeyframes prefix={`masks.#${displayContainer.id}.adjustments.`}>
          {visibleSections.map((sectionName) => {
            const title = t(`editor.adjustments.sections.${sectionName}` as ParseKeys);
            return (
              <CollapsibleSection
                key={sectionName}
                title={title}
                isOpen={collapsibleState[sectionName]}
                isContentVisible={isToolActive(activeTools, sectionName)}
                onToggle={() => handleToggleSection(sectionName)}
                onToggleVisibility={() => handleToggleVisibility(sectionName)}
                onContextMenu={(e: any) => handleSectionContextMenu(e, sectionName)}
              >
                <AdjustmentSection
                  sectionName={sectionName}
                  activeTools={activeTools}
                  onToggleTool={handleToggleVisibility}
                  adjustments={displayContainer.adjustments}
                  setAdjustments={setMaskContainerAdjustments}
                  isForMask={true}
                  appSettings={appSettings}
                  onDragStateChange={onDragStateChange}
                />
              </CollapsibleSection>
            );
          })}
        </LookSliderKeyframes>
      </div>
    </div>
  );
}
