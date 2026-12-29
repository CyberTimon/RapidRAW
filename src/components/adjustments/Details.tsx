import { useNegativeAnalysisStore } from '../../store/useNegativeAnalysisStore';
import { memo } from 'react';
import { useTranslation } from 'react-i18next';
import { Loader2, Scan } from 'lucide-react';
import Slider, { SliderChangeEvent } from '../ui/Slider';
import Text from '../ui/Text';
import { TextVariants } from '../../types/typography';
import { SpatialEffect } from './Effects';
import {
  Adjustments,
  DenoiseMethod,
  DetailsAdjustment,
  getAdjustmentToolOrder,
  getAiDenoiseEnablePatch,
  getHiddenAdjustmentTools,
  areSectionPropsEqual,
} from '../../utils/adjustments';
import { AppSettings } from '../../types/settings';
import AdjustmentSubSection from './AdjustmentSubSection';
import { canvasToolState, useEditorStore } from '../../store/useEditorStore';
import { selectAiModelDownloadStatus, useProcessStore } from '../../store/useProcessStore';
import { useVideoKind } from '../../store/videoIntegration';

interface DetailsPanelProps {
  adjustments: Adjustments;
  setAdjustments(adjustments: Partial<Adjustments>): any;
  appSettings: AppSettings | null;
  isForMask?: boolean;
  onDragStateChange?: (isDragging: boolean) => void;
}

function DetailsPanel({
  adjustments,
  setAdjustments,
  appSettings,
  isForMask = false,
  onDragStateChange,
}: DetailsPanelProps) {
  const { t } = useTranslation();
  const analysisEditing = useNegativeAnalysisStore((s) => s.editing);
  const setAnalysisEditing = useNegativeAnalysisStore((s) => s.setEditing);
  const resetAnalysisRegion = useNegativeAnalysisStore((s) => s.reset);
  const setEditor = useEditorStore((state) => state.setEditor);
  const aiDenoiseProgress = useEditorStore((state) =>
    state.selectedImage ? state.aiDenoiseProgress[state.selectedImage.path] : undefined,
  );
  const aiUpscaleProgress = useEditorStore((state) =>
    state.selectedImage ? state.aiUpscaleProgress[state.selectedImage.path] : undefined,
  );
  const aiShakeReductionProgress = useEditorStore((state) =>
    state.selectedImage ? state.aiShakeReductionProgress[state.selectedImage.path] : undefined,
  );
  const aiModelDownloadStatus = useProcessStore(selectAiModelDownloadStatus);
  const isVideo = useVideoKind() !== 'none';

  const handleAdjustmentChange = (key: string, value: string) => {
    const numericValue = parseInt(value, 10);
    setAdjustments((prev: Partial<Adjustments>) => ({ ...prev, [key]: numericValue }));
  };

  const handleFloatAdjustmentChange = (key: string, value: string) => {
    setAdjustments((prev: Partial<Adjustments>) => ({ ...prev, [key]: parseFloat(value) }));
  };

  const isAiFree = appSettings?.aiProvider === 'ai-free';
  const denoiseMethod = adjustments.aiDenoiseEnabled
    ? (adjustments.aiDenoiseMethod ?? DenoiseMethod.Ai)
    : isAiFree
      ? DenoiseMethod.Bm3d
      : DenoiseMethod.Ai;
  const hiddenTools = getHiddenAdjustmentTools(appSettings?.adjustmentLayout);
  const toolOrder = getAdjustmentToolOrder('details', appSettings?.adjustmentLayout?.toolOrder);

  return (
    <div className="flex flex-col gap-4">
      {!hiddenTools.includes('sharpening') && (
        <AdjustmentSubSection
          id="sharpening"
          order={toolOrder.indexOf('sharpening')}
          title={t('adjustments.details.sharpening')}
        >
          <Slider
            resetKey="sharpness"
            label={t('adjustments.details.sharpness')}
            max={100}
            min={-100}
            onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.Sharpness, e.target.value)}
            step={1}
            value={adjustments.sharpness}
            onDragStateChange={onDragStateChange}
          />
          {!isForMask && (
            <Slider
              resetKey="sharpnessThreshold"
              label={t('adjustments.details.threshold')}
              max={80}
              min={0}
              onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.SharpnessThreshold, e.target.value)}
              step={1}
              value={adjustments.sharpnessThreshold ?? 15}
              onDragStateChange={onDragStateChange}
              defaultValue={15}
              fillOrigin="min"
            />
          )}
        </AdjustmentSubSection>
      )}

      {!hiddenTools.includes('presence') && (
        <AdjustmentSubSection
          id="presence"
          order={toolOrder.indexOf('presence')}
          title={t('adjustments.details.presence')}
        >
          <Slider
            resetKey="clarity"
            label={t('adjustments.details.clarity')}
            max={100}
            min={-100}
            onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.Clarity, e.target.value)}
            speedEditId={DetailsAdjustment.Clarity}
            step={1}
            value={adjustments.clarity}
            onDragStateChange={onDragStateChange}
          />
          <Slider
            resetKey="dehaze"
            label={t('adjustments.details.dehaze')}
            max={100}
            min={-100}
            onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.Dehaze, e.target.value)}
            speedEditId={DetailsAdjustment.Dehaze}
            step={1}
            value={adjustments.dehaze}
            onDragStateChange={onDragStateChange}
          />
          <Slider
            resetKey="structure"
            label={t('adjustments.details.structure')}
            max={100}
            min={-100}
            onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.Structure, e.target.value)}
            speedEditId={DetailsAdjustment.Structure}
            step={1}
            value={adjustments.structure}
            onDragStateChange={onDragStateChange}
          />
          {!isForMask && (
            <div
              data-center-marker-controls="centre"
              onPointerDown={() => setEditor(canvasToolState({ activeCenterMarker: 'centre' }))}
            >
              <Slider
                resetKey="centré"
                label={t('adjustments.details.centre')}
                max={100}
                min={-100}
                onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.Centré, e.target.value)}
                step={1}
                value={adjustments.centré}
                onDragStateChange={onDragStateChange}
              />
            </div>
          )}
        </AdjustmentSubSection>
      )}

      {!hiddenTools.includes('noiseReduction') && (
        <AdjustmentSubSection
          id="noiseReduction"
          order={toolOrder.indexOf('noiseReduction')}
          title={t('adjustments.details.noiseReduction')}
        >
          <Slider
            resetKey="lumaNoiseReduction"
            label={t('adjustments.details.luminance')}
            max={100}
            min={isForMask ? -100 : 0}
            onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.LumaNoiseReduction, e.target.value)}
            step={1}
            value={adjustments.lumaNoiseReduction}
            onDragStateChange={onDragStateChange}
          />
          <Slider
            resetKey="colorNoiseReduction"
            label={t('adjustments.details.color')}
            max={100}
            min={isForMask ? -100 : 0}
            onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.ColorNoiseReduction, e.target.value)}
            step={1}
            value={adjustments.colorNoiseReduction}
            onDragStateChange={onDragStateChange}
          />
          {!isForMask && !isVideo && (
            <div className="mt-2">
              <SpatialEffect
                enabled={!!adjustments.aiDenoiseEnabled}
                label={
                  denoiseMethod === DenoiseMethod.Ai
                    ? t('adjustments.details.aiDenoise')
                    : t('adjustments.details.classicDenoise')
                }
                onToggle={(enabled: boolean) =>
                  setAdjustments((prev: Partial<Adjustments>) => ({
                    ...prev,
                    ...(enabled ? getAiDenoiseEnablePatch(appSettings?.aiProvider) : { aiDenoiseEnabled: false }),
                  }))
                }
              >
                {aiDenoiseProgress !== undefined ? (
                  <div className="flex flex-col items-center justify-center gap-1 p-4 text-text-secondary text-center">
                    <div className="flex items-center gap-2">
                      <Loader2 size={16} className="animate-spin shrink-0" />
                      <Text variant={TextVariants.label}>
                        {aiModelDownloadStatus
                          ? t('editor.masks.settings.aiModelDownloading')
                          : t('editor.ai.denoising')}
                      </Text>
                    </div>
                    <Text variant={TextVariants.small} className="text-accent">
                      {aiModelDownloadStatus || `${Math.round(aiDenoiseProgress * 100)}%`}
                    </Text>
                  </div>
                ) : (
                  <>
                    <Slider
                      resetKey="aiDenoiseAmount"
                      label={t('adjustments.effects.amount')}
                      max={100}
                      min={0}
                      defaultValue={100}
                      onChange={(e: SliderChangeEvent) =>
                        handleAdjustmentChange(DetailsAdjustment.AiDenoiseAmount, String(e.target.value))
                      }
                      step={1}
                      value={adjustments.aiDenoiseAmount ?? 100}
                      onDragStateChange={onDragStateChange}
                      fillOrigin="min"
                    />
                    <Slider
                      resetKey="aiDenoiseDetail"
                      label={t('adjustments.details.aiDenoiseDetail')}
                      max={100}
                      min={0}
                      onChange={(e: SliderChangeEvent) =>
                        handleAdjustmentChange(DetailsAdjustment.AiDenoiseDetail, String(e.target.value))
                      }
                      step={1}
                      value={adjustments.aiDenoiseDetail ?? 15}
                      defaultValue={15}
                      onDragStateChange={onDragStateChange}
                      fillOrigin="min"
                    />
                  </>
                )}
              </SpatialEffect>
            </div>
          )}
        </AdjustmentSubSection>
      )}

      {!isForMask && !isVideo && !isAiFree && !hiddenTools.includes('enhance') && (
        <AdjustmentSubSection
          id="enhance"
          order={toolOrder.indexOf('enhance')}
          title={t('adjustments.details.enhance')}
        >
          <div className="space-y-3">
            <SpatialEffect
              enabled={!!adjustments.shakeReductionEnabled}
              label={t('adjustments.details.shakeReduction')}
              onToggle={(enabled: boolean) =>
                setAdjustments((prev: Partial<Adjustments>) => ({ ...prev, shakeReductionEnabled: enabled }))
              }
            >
              {aiShakeReductionProgress !== undefined ? (
                <div className="flex flex-col items-center justify-center gap-1 p-4 text-text-secondary text-center">
                  <div className="flex items-center gap-2">
                    <Loader2 size={16} className="animate-spin shrink-0" />
                    <Text variant={TextVariants.label}>
                      {aiModelDownloadStatus
                        ? t('editor.masks.settings.aiModelDownloading')
                        : t('editor.ai.reducingShake')}
                    </Text>
                  </div>
                  <Text variant={TextVariants.small} className="text-accent">
                    {aiModelDownloadStatus || `${Math.round(aiShakeReductionProgress * 100)}%`}
                  </Text>
                </div>
              ) : (
                <Text variant={TextVariants.small} className="text-text-secondary">
                  {t('adjustments.details.shakeReductionHint')}
                </Text>
              )}
            </SpatialEffect>
            <SpatialEffect
              enabled={!!adjustments.aiUpscaleEnabled}
              label={t('adjustments.details.aiUpscale')}
              onToggle={(enabled: boolean) =>
                setAdjustments((prev: Partial<Adjustments>) => ({ ...prev, aiUpscaleEnabled: enabled }))
              }
            >
              {aiUpscaleProgress !== undefined ? (
                <div className="flex flex-col items-center justify-center gap-1 p-4 text-text-secondary text-center">
                  <div className="flex items-center gap-2">
                    <Loader2 size={16} className="animate-spin shrink-0" />
                    <Text variant={TextVariants.label}>
                      {aiModelDownloadStatus ? t('editor.masks.settings.aiModelDownloading') : t('editor.ai.upscaling')}
                    </Text>
                  </div>
                  <Text variant={TextVariants.small} className="text-accent">
                    {aiModelDownloadStatus || `${Math.round(aiUpscaleProgress * 100)}%`}
                  </Text>
                </div>
              ) : (
                <Slider
                  resetKey="aiUpscaleDetail"
                  label={t('adjustments.details.aiUpscaleDetail')}
                  max={100}
                  min={0}
                  defaultValue={30}
                  onChange={(e: SliderChangeEvent) =>
                    handleAdjustmentChange(DetailsAdjustment.AiUpscaleDetail, String(e.target.value))
                  }
                  step={1}
                  value={adjustments.aiUpscaleDetail ?? 30}
                  onDragStateChange={onDragStateChange}
                  fillOrigin="min"
                />
              )}
            </SpatialEffect>
          </div>
        </AdjustmentSubSection>
      )}

      {!isForMask && !hiddenTools.includes('chromaticAberration') && (
        <AdjustmentSubSection
          id="chromaticAberration"
          order={toolOrder.indexOf('chromaticAberration')}
          title={t('adjustments.details.chromaticAberration')}
        >
          <Slider
            resetKey="chromaticAberrationRedCyan"
            label={t('adjustments.details.redCyan')}
            max={100}
            min={-100}
            onChange={(e: any) => handleAdjustmentChange(DetailsAdjustment.ChromaticAberrationRedCyan, e.target.value)}
            step={1}
            value={adjustments.chromaticAberrationRedCyan}
            onDragStateChange={onDragStateChange}
          />
          <Slider
            resetKey="chromaticAberrationBlueYellow"
            label={t('adjustments.details.blueYellow')}
            max={100}
            min={-100}
            onChange={(e: any) =>
              handleAdjustmentChange(DetailsAdjustment.ChromaticAberrationBlueYellow, e.target.value)
            }
            step={1}
            value={adjustments.chromaticAberrationBlueYellow}
            onDragStateChange={onDragStateChange}
          />
        </AdjustmentSubSection>
      )}

      {!isForMask && !hiddenTools.includes('negativeConversion') && (
        <AdjustmentSubSection
          id="negativeConversion"
          order={toolOrder.indexOf('negativeConversion')}
          title={t('adjustments.details.negativeConversion')}
        >
          <SpatialEffect
            enabled={!!adjustments.negativeConversionEnabled}
            label={t('adjustments.details.convertNegative')}
            onToggle={(enabled: boolean) =>
              setAdjustments((prev: Partial<Adjustments>) => ({ ...prev, negativeConversionEnabled: enabled }))
            }
          >
            <div className="flex flex-col gap-2 py-2">
              <button
                type="button"
                aria-pressed={analysisEditing}
                className={`flex items-center gap-3 w-full p-2.5 rounded-lg bg-surface text-sm font-medium hover:bg-card-active transition-colors ${
                  analysisEditing ? 'text-accent' : 'text-text-secondary hover:text-text-primary'
                }`}
                onClick={() => setAnalysisEditing(!analysisEditing)}
              >
                <Scan size={16} aria-hidden="true" />
                {t('adjustments.details.adjustAnalysisRegion')}
              </button>
              {analysisEditing && (
                <Text variant={TextVariants.small}>{t('adjustments.details.applyAnalysisRegionHint')}</Text>
              )}
              <button
                type="button"
                className="self-end px-2 py-1 rounded text-text-secondary hover:text-text-primary hover:bg-surface text-xs transition-colors"
                onClick={resetAnalysisRegion}
              >
                {t('adjustments.details.resetAnalysisRegion')}
              </button>
            </div>
            <Slider
              resetKey="negativeRedWeight"
              label={t('adjustments.details.negativeRed')}
              max={2}
              min={0.5}
              defaultValue={1}
              onChange={(e: SliderChangeEvent) =>
                handleFloatAdjustmentChange(DetailsAdjustment.NegativeRedWeight, String(e.target.value))
              }
              step={0.01}
              value={adjustments.negativeRedWeight ?? 1}
              onDragStateChange={onDragStateChange}
              fillOrigin="min"
            />
            <Slider
              resetKey="negativeGreenWeight"
              label={t('adjustments.details.negativeGreen')}
              max={2}
              min={0.5}
              defaultValue={1}
              onChange={(e: SliderChangeEvent) =>
                handleFloatAdjustmentChange(DetailsAdjustment.NegativeGreenWeight, String(e.target.value))
              }
              step={0.01}
              value={adjustments.negativeGreenWeight ?? 1}
              onDragStateChange={onDragStateChange}
              fillOrigin="min"
            />
            <Slider
              resetKey="negativeBlueWeight"
              label={t('adjustments.details.negativeBlue')}
              max={2}
              min={0.5}
              defaultValue={1}
              onChange={(e: SliderChangeEvent) =>
                handleFloatAdjustmentChange(DetailsAdjustment.NegativeBlueWeight, String(e.target.value))
              }
              step={0.01}
              value={adjustments.negativeBlueWeight ?? 1}
              onDragStateChange={onDragStateChange}
              fillOrigin="min"
            />
            <Slider
              resetKey="negativeExposure"
              label={t('adjustments.details.negativeExposure')}
              max={2}
              min={-2}
              onChange={(e: SliderChangeEvent) =>
                handleFloatAdjustmentChange(DetailsAdjustment.NegativeExposure, String(e.target.value))
              }
              step={0.05}
              value={adjustments.negativeExposure ?? 0}
              onDragStateChange={onDragStateChange}
            />
            <Slider
              resetKey="negativeContrast"
              label={t('adjustments.details.negativeContrast')}
              max={2.5}
              min={0.5}
              defaultValue={1}
              onChange={(e: SliderChangeEvent) =>
                handleFloatAdjustmentChange(DetailsAdjustment.NegativeContrast, String(e.target.value))
              }
              step={0.05}
              value={adjustments.negativeContrast ?? 1}
              onDragStateChange={onDragStateChange}
              fillOrigin="min"
            />
          </SpatialEffect>
        </AdjustmentSubSection>
      )}
    </div>
  );
}

export default memo(DetailsPanel, areSectionPropsEqual('details'));
