import { useEffect, useRef, useState } from 'react';
import { Crosshair, Eye, EyeOff, Hand, Loader2, RefreshCw } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import Slider, { SliderChangeEvent } from '../ui/Slider';
import Text from '../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';
import { Adjustments } from '../../utils/adjustments';
import { Mask } from '../../types/masks';
import { createSubMask } from '../../utils/maskUtils';
import { useEditorStore } from '../../store/useEditorStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useAiMasking } from '../../hooks/useAiMasking';
import { sampleSkinReference } from '../../utils/backendPayload';
import {
  formatSkinDeviation,
  hasSkinToneMask,
  hueSliderOnSkinLine,
  normalizeSkinTone,
  SkinTone,
  SkinToneReference,
  SkinToneSliderKey,
  skinToneMask,
} from '../../utils/skinTone';

interface SkinTonePanelProps {
  adjustments: Adjustments;
  setAdjustments(adjustments: Partial<Adjustments> | ((prev: Adjustments) => Adjustments), label?: string): void;
  onDragStateChange?: (isDragging: boolean) => void;
}

const referenceCss = ({ hue, saturation, value }: SkinToneReference) => {
  const v = Math.min(1, value);
  const chroma = v * saturation;
  const x = chroma * (1 - Math.abs(((hue / 60) % 2) - 1));
  const sector = Math.floor((((hue % 360) + 360) % 360) / 60);
  const [r, g, b] = [
    [chroma, x, 0],
    [x, chroma, 0],
    [0, chroma, x],
    [0, x, chroma],
    [x, 0, chroma],
    [chroma, 0, x],
  ][sector].map((c) => Math.round((c + v - chroma) * 255));
  return `rgb(${r}, ${g}, ${b})`;
};

/** How long the other adjustments must stay still before the skin reference is measured again. */
const REFERENCE_DEBOUNCE_MS = 700;
/** Measure, correct and measure again this many times at most when aligning to the skin line. */
const ALIGN_PASSES = 4;
/** Close enough to the skin line, in degrees of the vectorscope. */
const ALIGN_TOLERANCE_DEGREES = 0.5;
/** Scope readings from frames rendered before a correction arrives within this time and are skipped. */
const ALIGN_SETTLE_MS = 400;
/** Give up when no new reading comes for this long. */
const ALIGN_TIMEOUT_MS = 4000;

const iconButtonClass =
  'shrink-0 p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-card-active transition-colors disabled:opacity-40 disabled:pointer-events-none';

export default function SkinTonePanel({ adjustments, setAdjustments, onDragStateChange }: SkinTonePanelProps) {
  const { t } = useTranslation();
  const { handleGenerateAiSkinMask, handleCancelAiTask } = useAiMasking();
  const skinTone = normalizeSkinTone(adjustments.skinTone);
  const mask = skinToneMask(skinTone);
  const hasMask = hasSkinToneMask(skinTone);
  const isGenerating = useProcessStore((state) => !!(mask && state.activeAiTasks[mask.id]));
  const selectedPath = useEditorStore((state) => state.selectedImage?.path);
  const isImageReady = useEditorStore((state) => !!state.selectedImage?.isReady);
  const showSkinMask = useEditorStore((state) => state.showSkinMask);
  const stats = useEditorStore((state) => state.skinScopeStats);
  const setEditor = useEditorStore((state) => state.setEditor);
  const [isAligning, setIsAligning] = useState(false);
  const regeneratedRef = useRef<string | null>(null);
  const alignRef = useRef<{ passes: number; settlesAt: number; timeout?: ReturnType<typeof setTimeout> } | null>(null);

  const updateSkinTone = (changes: Partial<SkinTone>, label?: string) =>
    setAdjustments(
      (prev: Adjustments) => ({ ...prev, skinTone: { ...normalizeSkinTone(prev.skinTone), ...changes } }),
      label,
    );

  /**
   * Measures the skin's average colour where the tool works. It follows every adjustment made
   * before that stage, so it is kept out of the undo history and simply measured again.
   */
  const sampleReference = async () => {
    const { selectedImage } = useEditorStore.getState();
    if (!selectedImage?.isReady) return;
    const path = selectedImage.path;
    try {
      const reference = await sampleSkinReference(useEditorStore.getState().adjustments);
      if (!reference) return;
      setEditor((state) => {
        if (state.selectedImage?.path !== path || !hasSkinToneMask(state.adjustments.skinTone)) return {};
        const skin = normalizeSkinTone(state.adjustments.skinTone);
        return { adjustments: { ...state.adjustments, skinTone: { ...skin, reference } } };
      });
    } catch (error) {
      console.error('Failed to sample the skin reference:', error);
    }
  };

  const generateMask = async () => {
    let subMaskId = mask?.id;
    if (!subMaskId) {
      const subMask = createSubMask(Mask.AiSkin, { width: 1000, height: 1000 });
      subMaskId = subMask.id;
      updateSkinTone({ subMasks: [subMask], reference: null }, t('adjustments.color.skinTone.detect'));
    }
    if (await handleGenerateAiSkinMask(subMaskId)) await sampleReference();
  };

  // A pasted Skin Tone brings its sliders but not the mask of another photo: find this photo's skin.
  useEffect(() => {
    if (!mask || hasMask || isGenerating || !isImageReady || !selectedPath) return;
    const key = `${selectedPath}:${mask.id}`;
    if (regeneratedRef.current === key) return;
    regeneratedRef.current = key;
    generateMask();
  }, [mask?.id, hasMask, isGenerating, isImageReady, selectedPath]);

  useEffect(() => () => setEditor({ showSkinMask: false }), [selectedPath, setEditor]);

  // Exposure, white balance, calibration and the rest change the skin before this tool sees it.
  useEffect(() => {
    if (!hasMask || !isImageReady) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = () => {
      clearTimeout(timer);
      timer = setTimeout(sampleReference, REFERENCE_DEBOUNCE_MS);
    };
    schedule();
    const unsubscribe = useEditorStore.subscribe((state, prev) => {
      if (state.adjustments === prev.adjustments) return;
      const changed = Object.keys(state.adjustments).some(
        (key) =>
          key !== 'skinTone' &&
          state.adjustments[key as keyof Adjustments] !== prev.adjustments[key as keyof Adjustments],
      );
      if (changed) schedule();
    });
    return () => {
      clearTimeout(timer);
      unsubscribe();
    };
  }, [hasMask, isImageReady, selectedPath]);

  const stopAligning = () => {
    clearTimeout(alignRef.current?.timeout);
    alignRef.current = null;
    setIsAligning(false);
  };

  const alignPass = (deviation: number, label?: string) => {
    const align = alignRef.current;
    if (!align) return;
    const current = normalizeSkinTone(useEditorStore.getState().adjustments.skinTone).hue;
    const next = hueSliderOnSkinLine(current, deviation);
    if (Math.abs(deviation) < ALIGN_TOLERANCE_DEGREES || align.passes <= 0 || next === current) {
      stopAligning();
      return;
    }
    align.passes -= 1;
    align.settlesAt = Date.now() + ALIGN_SETTLE_MS;
    clearTimeout(align.timeout);
    align.timeout = setTimeout(stopAligning, ALIGN_TIMEOUT_MS);
    updateSkinTone({ hue: next }, label);
  };

  // Each new reading of the vectorscope after a correction corrects what is left.
  useEffect(() => {
    if (alignRef.current && stats?.fromMask && Date.now() >= alignRef.current.settlesAt) {
      alignPass(stats.deviation);
    }
  }, [stats]);

  useEffect(() => stopAligning, [selectedPath]);

  const handleSlider = (key: SkinToneSliderKey) => (e: SliderChangeEvent) =>
    updateSkinTone({ [key]: Number(e.target.value) });

  const alignToSkinLine = () => {
    if (!stats?.fromMask || isAligning) return;
    alignRef.current = { passes: ALIGN_PASSES, settlesAt: 0 };
    setIsAligning(true);
    alignPass(stats.deviation, t('adjustments.color.skinTone.alignToLine'));
  };

  const renderSlider = (key: SkinToneSliderKey, label: string, min = -100, disabled = false) => (
    <Slider
      key={key}
      label={label}
      max={100}
      min={min}
      step={1}
      defaultValue={0}
      resetKey={`skinTone.${key}`}
      value={skinTone[key] || 0}
      onChange={handleSlider(key)}
      onDragStateChange={onDragStateChange}
      disabled={disabled}
    />
  );

  const hasReference = !!skinTone.reference;

  return (
    <div className="flex flex-col gap-3">
      {!hasMask ? (
        <button
          className="w-full flex items-center justify-center gap-2 px-3 py-2 rounded-md bg-bg-primary hover:bg-card-active text-text-primary transition-colors disabled:opacity-50"
          disabled={isGenerating || !isImageReady}
          onClick={isGenerating && mask ? () => handleCancelAiTask(mask.id) : generateMask}
        >
          {isGenerating ? <Loader2 size={16} className="animate-spin shrink-0" /> : <Hand size={16} />}
          <Text variant={TextVariants.label}>
            {isGenerating ? t('adjustments.color.skinTone.detecting') : t('adjustments.color.skinTone.detect')}
          </Text>
        </button>
      ) : (
        <div className="flex flex-col gap-1 px-1">
          <div className="flex items-center gap-2 min-w-0">
            <div
              className="w-7 h-7 rounded-full shrink-0 ring-1 ring-white/20"
              style={{ background: skinTone.reference ? referenceCss(skinTone.reference) : 'transparent' }}
              data-tooltip={t('adjustments.color.skinTone.referenceTooltip')}
            />
            <div className="grow min-w-0">
              <Text color={TextColors.primary} weight={TextWeights.medium} className="truncate">
                {t('adjustments.color.skinTone.reference')}
              </Text>
              <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
                {stats?.fromMask
                  ? formatSkinDeviation(stats.deviation, t)
                  : t('adjustments.color.skinTone.scopePending')}
              </Text>
            </div>
          </div>
          <div className="flex items-center gap-1">
            <button
              className="grow min-w-0 flex items-center justify-center gap-2 px-2 py-1.5 rounded-md bg-bg-primary hover:bg-card-active text-text-primary transition-colors disabled:opacity-50 disabled:pointer-events-none"
              data-tooltip={stats?.fromMask ? undefined : t('adjustments.color.skinTone.scopePending')}
              disabled={!stats?.fromMask || isAligning}
              onClick={alignToSkinLine}
            >
              {isAligning ? (
                <Loader2 size={14} className="animate-spin shrink-0" />
              ) : (
                <Crosshair size={14} className="shrink-0" />
              )}
              <Text variant={TextVariants.label} className="truncate">
                {t('adjustments.color.skinTone.alignToLine')}
              </Text>
            </button>
            <button
              className={clsx(iconButtonClass, showSkinMask && 'text-accent')}
              data-tooltip={t('adjustments.color.skinTone.showMask')}
              onClick={() => setEditor({ showSkinMask: !showSkinMask })}
            >
              {showSkinMask ? <Eye size={16} /> : <EyeOff size={16} />}
            </button>
            <button
              className={iconButtonClass}
              data-tooltip={t('adjustments.color.skinTone.redetect')}
              disabled={isGenerating}
              onClick={generateMask}
            >
              {isGenerating ? <Loader2 size={16} className="animate-spin" /> : <RefreshCw size={16} />}
            </button>
          </div>
        </div>
      )}

      <div className={clsx(!hasMask && 'opacity-50 pointer-events-none')}>
        <Text color={TextColors.primary} weight={TextWeights.medium} className="mb-1">
          {t('adjustments.color.skinTone.color')}
        </Text>
        {renderSlider('hue', t('adjustments.color.skinTone.hue'))}
        {renderSlider('saturation', t('adjustments.color.skinTone.saturation'))}
        {renderSlider('luminance', t('adjustments.color.skinTone.luminance'))}

        <Text color={TextColors.primary} weight={TextWeights.medium} className="mt-3 mb-1">
          {t('adjustments.color.skinTone.uniformity')}
        </Text>
        {!hasReference && hasMask && (
          <Text variant={TextVariants.small} color={TextColors.secondary} className="mb-1">
            {t('adjustments.color.skinTone.needsReference')}
          </Text>
        )}
        {renderSlider('hueUniformity', t('adjustments.color.skinTone.hue'), 0, !hasReference)}
        {renderSlider('saturationUniformity', t('adjustments.color.skinTone.saturation'), 0, !hasReference)}
        {renderSlider('luminanceUniformity', t('adjustments.color.skinTone.luminance'), 0, !hasReference)}

        <Text color={TextColors.primary} weight={TextWeights.medium} className="mt-3 mb-1">
          {t('adjustments.color.skinTone.correction')}
        </Text>
        {renderSlider('redness', t('adjustments.color.skinTone.redness'), -100, !hasReference)}
      </div>
    </div>
  );
}
