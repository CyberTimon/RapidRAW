import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { toast } from 'react-toastify';
import { v4 as uuidv4 } from 'uuid';
import clsx from 'clsx';
import { Loader2, Replace, ScanFace, X } from 'lucide-react';
import Slider from '../ui/Slider';
import Switch from '../ui/Switch';
import Text from '../ui/Text';
import FaceSwapPicker from './FaceSwapPicker';
import { TextVariants } from '../../types/typography';
import { Adjustments, AiPatch, FACIAL_REFINE_TEMPLATE_KEY } from '../../utils/adjustments';
import { Mask, SubMaskMode } from '../../types/masks';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { selectAiModelDownloadStatus, useProcessStore } from '../../store/useProcessStore';
import { useSettingsStore } from '../../store/useSettingsStore';

interface DetectedFace {
  centerX: number;
  centerY: number;
  thumbnail: string;
  width: number;
}

interface FacialRefineProps {
  adjustments: Adjustments;
  onDragStateChange?: (isDragging: boolean) => void;
  setAdjustments(adjustments: Partial<Adjustments> | ((prev: Adjustments) => Adjustments)): void;
}

const FACE_SLIDERS = [
  { key: 'intensity', defaultValue: 0 },
  { key: 'blemish', defaultValue: 0 },
  { key: 'shine', defaultValue: 0 },
  { key: 'textureSmoothing', defaultValue: 0 },
  { key: 'eyes', defaultValue: 0 },
  { key: 'teeth', defaultValue: 0 },
] as const;

type FaceSliderKey = (typeof FACE_SLIDERS)[number]['key'];

type SwapSliderKey = 'feather' | 'light' | 'offsetX' | 'offsetY' | 'opacity' | 'pose' | 'rotation' | 'scale' | 'size';

// The face of another photo that replaces this face, by its place among that photo's
// faces from left to right, with the slider values that place and mix it.
type FaceSwap = Partial<Record<SwapSliderKey, number>> & {
  face: number;
  path: string;
  thumbnail: string;
};

interface SwapSlider {
  defaultValue: number;
  fillOrigin?: 'min';
  key: SwapSliderKey;
  max: number;
  min: number;
  suffix?: string;
}

// Placement moves the other face from where its eyes put it, in the face's own axes, and
// turns it the way this face's head is turned.
const SWAP_PLACEMENT_SLIDERS: SwapSlider[] = [
  { key: 'offsetX', defaultValue: 0, min: -25, max: 25 },
  { key: 'offsetY', defaultValue: 0, min: -25, max: 25 },
  { key: 'rotation', defaultValue: 0, min: -20, max: 20, suffix: '°' },
  { key: 'scale', defaultValue: 0, min: -20, max: 20, suffix: '%' },
  { key: 'pose', defaultValue: 100, min: 0, max: 100, fillOrigin: 'min', suffix: '%' },
];

const SWAP_BLEND_SLIDERS: SwapSlider[] = [
  { key: 'opacity', defaultValue: 100, min: 0, max: 100, fillOrigin: 'min' },
  { key: 'size', defaultValue: 0, min: -20, max: 30 },
  { key: 'feather', defaultValue: 50, min: 0, max: 100, fillOrigin: 'min' },
  { key: 'light', defaultValue: 50, min: 0, max: 100, fillOrigin: 'min' },
];

type FaceSettings = Partial<Record<FaceSliderKey, number>> & { swap?: FaceSwap | null };

interface DonorChoice {
  faceId: string;
  faces: DetectedFace[];
  path: string;
}

const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;
// A full file path makes the dialog open in that folder with the file name filled in.
const physicalPathOf = (path: string) => path.split('?vc=')[0];

const REFINE_DEBOUNCE_MS = 40;

const faceParameters = (patch: AiPatch) => patch.subMasks[0]?.parameters ?? {};

const withFaceParameters = (patch: AiPatch, parameters: Record<string, unknown>): AiPatch => ({
  ...patch,
  subMasks: [{ ...patch.subMasks[0], parameters: { ...faceParameters(patch), ...parameters } }],
});

const isSameFace = (patch: AiPatch, face: DetectedFace) => {
  const center = faceParameters(patch).faceCenter;
  return !!center && Math.hypot(center.x - face.centerX, center.y - face.centerY) < face.width * 0.5;
};

// The backend only needs the edits that change the pixels faces are read from, so the
// heavy maps and Facial Refine's own patches stay out of the request.
const sourceAdjustments = (adjustments: Adjustments) => ({
  ...adjustments,
  aiPatches: (adjustments.aiPatches || []).filter((patch) => !patch.faceRefine),
  fogDepthMap: null,
  lensBlurDepthMap: null,
  lutData: null,
  masks: [],
  relightNormalMap: null,
});

const requestFacePatch = async (center: { x: number; y: number }, parameters: Record<string, unknown>) =>
  JSON.parse(
    await invoke<string>('generate_face_refine_patch', {
      currentAdjustments: sourceAdjustments(useEditorStore.getState().adjustments),
      faceCenter: [center.x, center.y],
      parameters,
    }),
  );

export default function FacialRefine({ adjustments, setAdjustments, onDragStateChange }: FacialRefineProps) {
  const { t } = useTranslation();
  const [isDetecting, setIsDetecting] = useState(false);
  const [selectedFaceId, setSelectedFaceId] = useState<string | null>(null);
  const [busyFaces, setBusyFaces] = useState<Set<string>>(new Set());
  // Slider edits live here until their result is ready, so the image is only reprocessed
  // once per change, when the settings and the retouched face are committed together.
  const [drafts, setDrafts] = useState<Record<string, FaceSettings>>({});
  const [donorChoice, setDonorChoice] = useState<DonorChoice | null>(null);
  const [loadingDonorFor, setLoadingDonorFor] = useState<string | null>(null);
  const [pickerFaceId, setPickerFaceId] = useState<string | null>(null);
  const aiModelDownloadStatus = useProcessStore(selectAiModelDownloadStatus);
  const supportedTypes = useSettingsStore((state) => state.supportedTypes);

  const draftsRef = useRef(drafts);
  draftsRef.current = drafts;
  const queue = useRef<Promise<void>>(Promise.resolve());
  const queued = useRef(new Set<string>());
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>());

  const faces = (adjustments.aiPatches || []).filter((patch) => patch.faceRefine);
  const selectedFace = faces.find((face) => face.id === selectedFaceId) ?? faces[0];
  // Pasted settings wait here until the AI jobs have found this image's faces.
  const isPastePending = Array.isArray(adjustments[FACIAL_REFINE_TEMPLATE_KEY]);
  const isBusy = isDetecting || isPastePending;
  const faceName = (face: AiPatch) => t('adjustments.effects.facialRefineFace', { index: faces.indexOf(face) + 1 });

  useEffect(() => {
    const pendingTimers = timers.current;
    return () => pendingTimers.forEach((timer) => clearTimeout(timer));
  }, []);

  const reportFailure = useCallback(
    (err: unknown) => toast.error(t('adjustments.effects.facialRefineFailed', { error: String(err) })),
    [t],
  );

  const refineFace = useCallback(
    async (id: string) => {
      const patch = useEditorStore.getState().adjustments.aiPatches?.find((p) => p.id === id);
      if (!patch) return;

      const used: FaceSettings = { ...draftsRef.current[id] };
      const parameters = { ...faceParameters(patch), ...used };
      setBusyFaces((prev) => new Set(prev).add(id));
      try {
        const patchData = await requestFacePatch(parameters.faceCenter, parameters);
        useEditorStore.getState().patchesSentToBackend.delete(id);
        setAdjustments((prev: Adjustments) => ({
          ...prev,
          aiPatches: (prev.aiPatches || []).map((p) =>
            p.id === id ? { ...withFaceParameters(p, used), patchData } : p,
          ),
        }));
        // Anything moved again while this was running stays pending for the next pass.
        setDrafts((prev) => {
          const remaining = { ...prev[id] };
          (Object.keys(used) as (keyof FaceSettings)[]).forEach((key) => {
            if (remaining[key] === used[key]) delete remaining[key];
          });
          const next = { ...prev };
          if (Object.keys(remaining).length > 0) next[id] = remaining;
          else delete next[id];
          return next;
        });
      } catch (err) {
        reportFailure(err);
      } finally {
        setBusyFaces((prev) => {
          const next = new Set(prev);
          next.delete(id);
          return next;
        });
      }
    },
    [reportFailure, setAdjustments],
  );

  // Faces are refined one after another, each from the settings it has when its turn comes.
  const requestRefine = useCallback(
    (id: string) => {
      if (queued.current.has(id)) return;
      queued.current.add(id);
      queue.current = queue.current.then(() => {
        queued.current.delete(id);
        return refineFace(id);
      });
    },
    [refineFace],
  );

  const scheduleRefine = (id: string) => {
    clearTimeout(timers.current.get(id));
    timers.current.set(
      id,
      setTimeout(() => requestRefine(id), REFINE_DEBOUNCE_MS),
    );
  };

  const handleDetect = async () => {
    setIsDetecting(true);
    try {
      const current = useEditorStore.getState().adjustments;
      const detected = await invoke<DetectedFace[]>('detect_faces_for_refine', {
        currentAdjustments: sourceAdjustments(current),
      });
      if (detected.length === 0) {
        toast.info(t('adjustments.effects.facialRefineNoFaces'));
        return;
      }

      const existing = (current.aiPatches || []).filter((p) => p.faceRefine);
      const nextFaces: AiPatch[] = [];
      for (const [index, face] of detected.entries()) {
        const location = { faceCenter: { x: face.centerX, y: face.centerY }, thumbnail: face.thumbnail };
        const name = t('adjustments.effects.facialRefineFace', { index: index + 1 });
        const known = existing.find((patch) => isSameFace(patch, face));
        if (known) {
          nextFaces.push({ ...withFaceParameters(known, location), name });
          continue;
        }

        const parameters: Record<string, unknown> = { lines: [], ...location };
        FACE_SLIDERS.forEach((slider) => (parameters[slider.key] = slider.defaultValue));
        nextFaces.push({
          id: uuidv4(),
          faceRefine: true,
          invert: false,
          isLoading: false,
          name,
          patchData: await requestFacePatch(location.faceCenter, parameters),
          prompt: '',
          visible: true,
          subMasks: [
            {
              id: uuidv4(),
              invert: false,
              mode: SubMaskMode.Additive,
              opacity: 100,
              parameters,
              type: Mask.Retouch,
              visible: true,
            },
          ],
        });
      }

      // Every new face is committed at once, and face patches stay last so they are
      // applied on top of every other edit.
      const { patchesSentToBackend } = useEditorStore.getState();
      nextFaces.forEach((face) => patchesSentToBackend.delete(face.id));
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        aiPatches: [...(prev.aiPatches || []).filter((p) => !p.faceRefine), ...nextFaces],
      }));
      if (!nextFaces.some((face) => face.id === selectedFaceId)) {
        setSelectedFaceId(nextFaces[0].id);
      }
    } catch (err) {
      reportFailure(err);
    } finally {
      setIsDetecting(false);
    }
  };

  const handleSliderChange = (face: AiPatch, key: FaceSliderKey, value: number) => {
    setDrafts((prev) => ({ ...prev, [face.id]: { ...prev[face.id], [key]: value } }));
    scheduleRefine(face.id);
  };

  const handleToggleFace = (face: AiPatch, visible: boolean) => {
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      aiPatches: (prev.aiPatches || []).map((patch) => (patch.id === face.id ? { ...patch, visible } : patch)),
    }));
    if (visible && !face.patchData) scheduleRefine(face.id);
  };

  const handleRemoveFace = (id: string) => {
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      aiPatches: (prev.aiPatches || []).filter((patch) => patch.id !== id),
    }));
  };

  const swapOf = (face: AiPatch): FaceSwap | null => {
    const draft = drafts[face.id];
    return draft && draft.swap !== undefined ? draft.swap : (faceParameters(face).swap ?? null);
  };

  const applySwap = (face: AiPatch, swap: FaceSwap | null, isDragging = false) => {
    setDonorChoice(null);
    setDrafts((prev) => ({ ...prev, [face.id]: { ...prev[face.id], swap } }));
    if (isDragging) scheduleRefine(face.id);
    else requestRefine(face.id);
  };

  const currentPath = () => {
    const path = useEditorStore.getState().selectedImage?.path;
    return path ? physicalPathOf(path) : null;
  };

  const loadDonor = async (face: AiPatch, path: string) => {
    setLoadingDonorFor(face.id);
    try {
      const donorFaces = await invoke<DetectedFace[]>('detect_swap_faces', { path });
      if (donorFaces.length === 0) {
        toast.info(t('adjustments.effects.facialRefineSwapNoFaces'));
      } else if (donorFaces.length === 1) {
        applySwap(face, { face: 0, path, thumbnail: donorFaces[0].thumbnail });
      } else {
        setDonorChoice({ faceId: face.id, faces: donorFaces, path });
      }
    } catch (err) {
      reportFailure(err);
    } finally {
      setLoadingDonorFor(null);
    }
  };

  const browseForDonor = async (face: AiPatch) => {
    const extensions = [...(supportedTypes?.raw ?? []), ...(supportedTypes?.nonRaw ?? [])];
    const picked = await open({
      defaultPath: currentPath() ?? undefined,
      directory: false,
      filters:
        extensions.length > 0
          ? [
              {
                name: t('adjustments.effects.facialRefineSwapFiles'),
                extensions: [...extensions, ...extensions.map((ext) => ext.toUpperCase())],
              },
            ]
          : [],
      multiple: false,
    });
    if (typeof picked === 'string') await loadDonor(face, picked);
  };

  // The other photo is usually one taken around this one, so the photos of the open
  // folder come first; the system dialog stays for photos elsewhere.
  const handleChooseDonor = (face: AiPatch) => {
    const current = currentPath();
    const hasOtherPhotos = useLibraryStore
      .getState()
      .imageList.some((image) => !image.is_virtual_copy && !image.is_cloud_placeholder && image.path !== current);
    if (hasOtherPhotos) setPickerFaceId(face.id);
    else browseForDonor(face);
  };

  const pickerFace = faces.find((face) => face.id === pickerFaceId) ?? null;

  const settingOf = (face: AiPatch, key: FaceSliderKey, defaultValue: number): number =>
    drafts[face.id]?.[key] ?? faceParameters(face)[key] ?? defaultValue;

  const handleApplyToAll = (source: AiPatch) => {
    const shared: FaceSettings = {};
    FACE_SLIDERS.forEach((slider) => (shared[slider.key] = settingOf(source, slider.key, slider.defaultValue)));

    const others = faces.filter((face) => face.id !== source.id);
    setDrafts((prev) => {
      const next = { ...prev };
      others.forEach((face) => (next[face.id] = { ...shared }));
      return next;
    });
    others.forEach((face) => scheduleRefine(face.id));
  };

  return (
    <div className="space-y-3">
      <button
        className="w-full flex items-center justify-center gap-2 px-3 py-2 rounded-md bg-bg-primary hover:bg-card-active text-text-primary transition-colors disabled:opacity-50"
        disabled={isBusy}
        onClick={handleDetect}
      >
        {isBusy ? <Loader2 size={16} className="animate-spin shrink-0" /> : <ScanFace size={16} />}
        <Text variant={TextVariants.label}>
          {isBusy
            ? t('adjustments.effects.facialRefineDetecting')
            : faces.length > 0
              ? t('adjustments.effects.facialRefineRedetect')
              : t('adjustments.effects.facialRefineDetect')}
        </Text>
      </button>

      {isDetecting && aiModelDownloadStatus && (
        <Text variant={TextVariants.small} className="text-accent text-center block">
          {t('editor.masks.settings.aiModelDownloading')}
          {aiModelDownloadStatus}
        </Text>
      )}

      {faces.length === 0 && !isBusy && (
        <Text variant={TextVariants.small} className="text-text-secondary block px-1">
          {t('adjustments.effects.facialRefineHint')}
        </Text>
      )}

      {faces.length > 0 && selectedFace && (
        <>
          <div className="flex flex-wrap gap-2 p-2 rounded-md bg-bg-primary">
            {faces.map((face) => (
              <div key={face.id} className="relative group">
                <button
                  aria-label={faceName(face)}
                  data-tooltip={faceName(face)}
                  className={clsx(
                    'relative w-12 h-12 rounded-full overflow-hidden ring-2 transition-all',
                    face.id === selectedFace.id ? 'ring-accent' : 'ring-transparent group-hover:ring-card-active',
                    !face.visible && 'opacity-40 grayscale',
                  )}
                  onClick={() => setSelectedFaceId(face.id)}
                >
                  <img
                    alt={faceName(face)}
                    className="w-full h-full object-cover"
                    draggable={false}
                    src={faceParameters(face).thumbnail}
                  />
                  {busyFaces.has(face.id) && (
                    <span className="absolute inset-0 flex items-center justify-center bg-black/50">
                      <Loader2 size={16} className="animate-spin text-white" />
                    </span>
                  )}
                </button>
                <button
                  aria-label={t('adjustments.effects.facialRefineRemove')}
                  className="absolute -top-1 -right-1 w-5 h-5 flex items-center justify-center rounded-full bg-bg-secondary text-text-secondary shadow-md opacity-0 group-hover:opacity-100 focus-visible:opacity-100 hover:bg-red-500 hover:text-white transition-all"
                  data-tooltip={t('adjustments.effects.facialRefineRemove')}
                  onClick={() => handleRemoveFace(face.id)}
                >
                  <X size={12} />
                </button>
              </div>
            ))}
          </div>

          <div className="flex items-center gap-2">
            <div className="grow">
              <Switch
                checked={selectedFace.visible}
                label={faceName(selectedFace)}
                onChange={(visible: boolean) => handleToggleFace(selectedFace, visible)}
              />
            </div>
            <button
              aria-label={t('adjustments.effects.facialRefineRemove')}
              className="p-1 rounded-md text-text-secondary hover:text-red-500 transition-colors"
              data-tooltip={t('adjustments.effects.facialRefineRemove')}
              onClick={() => handleRemoveFace(selectedFace.id)}
            >
              <X size={16} />
            </button>
          </div>

          <div className={clsx('transition-opacity', !selectedFace.visible && 'opacity-50 pointer-events-none')}>
            <FaceSwapControl
              choice={donorChoice?.faceId === selectedFace.id ? donorChoice : null}
              isLoading={loadingDonorFor === selectedFace.id}
              onCancelChoice={() => setDonorChoice(null)}
              onChoose={() => handleChooseDonor(selectedFace)}
              onPick={(swap) => applySwap(selectedFace, swap)}
              onDragStateChange={onDragStateChange}
              onSliderChange={(key, value) => {
                const swap = swapOf(selectedFace);
                if (swap) applySwap(selectedFace, { ...swap, [key]: value }, true);
              }}
              onRemove={() => applySwap(selectedFace, null)}
              swap={swapOf(selectedFace)}
            />

            {FACE_SLIDERS.map((slider) => (
              <Slider
                key={`${selectedFace.id}-${slider.key}`}
                defaultValue={slider.defaultValue}
                fillOrigin="min"
                label={t(`adjustments.effects.facialRefineParams.${slider.key}`)}
                max={100}
                min={0}
                onChange={(e: { target: { value: string } }) =>
                  handleSliderChange(selectedFace, slider.key, parseInt(e.target.value, 10))
                }
                onDragStateChange={onDragStateChange}
                step={1}
                value={settingOf(selectedFace, slider.key, slider.defaultValue)}
              />
            ))}
          </div>

          {faces.length > 1 && (
            <button
              className="w-full px-3 py-2 rounded-md bg-bg-primary hover:bg-card-active text-text-primary transition-colors"
              onClick={() => handleApplyToAll(selectedFace)}
            >
              <Text variant={TextVariants.label}>{t('adjustments.effects.facialRefineApplyToAll')}</Text>
            </button>
          )}
        </>
      )}

      <FaceSwapPicker
        currentPath={pickerFace ? currentPath() : null}
        isOpen={!!pickerFace}
        onBrowse={() => {
          setPickerFaceId(null);
          if (pickerFace) browseForDonor(pickerFace);
        }}
        onClose={() => setPickerFaceId(null)}
        onPick={(path) => {
          setPickerFaceId(null);
          if (pickerFace) loadDonor(pickerFace, path);
        }}
        selectedPath={pickerFace ? (swapOf(pickerFace)?.path ?? null) : null}
      />
    </div>
  );
}

interface FaceSwapControlProps {
  choice: DonorChoice | null;
  isLoading: boolean;
  onCancelChoice(): void;
  onChoose(): void;
  onPick(swap: FaceSwap): void;
  onDragStateChange?: (isDragging: boolean) => void;
  onSliderChange(key: SwapSliderKey, value: number): void;
  onRemove(): void;
  swap: FaceSwap | null;
}

function FaceSwapControl({
  choice,
  isLoading,
  onCancelChoice,
  onChoose,
  onPick,
  onDragStateChange,
  onSliderChange,
  onRemove,
  swap,
}: FaceSwapControlProps) {
  const { t } = useTranslation();

  return (
    <div className="mb-3 p-2 rounded-md bg-bg-primary space-y-2">
      <div className="flex items-center gap-2">
        {swap && (
          <img
            alt={fileName(swap.path)}
            className="w-8 h-8 rounded-full object-cover shrink-0"
            draggable={false}
            src={swap.thumbnail}
          />
        )}
        <div className="grow min-w-0">
          <Text variant={TextVariants.label} className="block">
            {t('adjustments.effects.facialRefineSwap')}
          </Text>
          <Text variant={TextVariants.small} className="text-text-secondary block truncate">
            {swap ? fileName(swap.path) : t('adjustments.effects.facialRefineSwapHint')}
          </Text>
        </div>
        <button
          aria-label={t('adjustments.effects.facialRefineSwapChoose')}
          className="p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-card-active transition-colors disabled:opacity-50"
          data-tooltip={t('adjustments.effects.facialRefineSwapChoose')}
          disabled={isLoading}
          onClick={onChoose}
        >
          {isLoading ? <Loader2 size={16} className="animate-spin" /> : <Replace size={16} />}
        </button>
        {swap && (
          <button
            aria-label={t('adjustments.effects.facialRefineSwapRemove')}
            className="p-1.5 rounded-md text-text-secondary hover:text-red-500 transition-colors"
            data-tooltip={t('adjustments.effects.facialRefineSwapRemove')}
            onClick={onRemove}
          >
            <X size={16} />
          </button>
        )}
      </div>

      {swap &&
        [
          { title: t('adjustments.effects.facialRefineSwapPlacement'), sliders: SWAP_PLACEMENT_SLIDERS },
          { title: t('adjustments.effects.facialRefineSwapBlend'), sliders: SWAP_BLEND_SLIDERS },
        ].map((group) => (
          <div key={group.title}>
            <Text variant={TextVariants.small} className="text-text-secondary block uppercase tracking-wide mt-1">
              {group.title}
            </Text>
            {group.sliders.map((slider) => (
              <Slider
                key={slider.key}
                defaultValue={slider.defaultValue}
                fillOrigin={slider.fillOrigin}
                label={t(`adjustments.effects.facialRefineSwapParams.${slider.key}`)}
                max={slider.max}
                min={slider.min}
                onChange={(e: { target: { value: string } }) =>
                  onSliderChange(slider.key, parseInt(e.target.value, 10))
                }
                onDragStateChange={onDragStateChange}
                step={1}
                suffix={slider.suffix}
                value={swap[slider.key] ?? slider.defaultValue}
              />
            ))}
          </div>
        ))}

      {choice && (
        <div className="space-y-2">
          <Text variant={TextVariants.small} className="text-text-secondary block">
            {t('adjustments.effects.facialRefineSwapPick')}
          </Text>
          <div className="flex flex-wrap items-center gap-2">
            {choice.faces.map((face, index) => (
              <button
                key={`${face.centerX}-${face.centerY}`}
                aria-label={t('adjustments.effects.facialRefineFace', { index: index + 1 })}
                className="w-10 h-10 rounded-full overflow-hidden ring-2 ring-transparent hover:ring-accent transition-all"
                data-tooltip={t('adjustments.effects.facialRefineFace', { index: index + 1 })}
                onClick={() => onPick({ face: index, path: choice.path, thumbnail: face.thumbnail })}
              >
                <img alt="" className="w-full h-full object-cover" draggable={false} src={face.thumbnail} />
              </button>
            ))}
            <button
              aria-label={t('adjustments.effects.facialRefineSwapCancel')}
              className="p-1 rounded-md text-text-secondary hover:text-text-primary transition-colors"
              data-tooltip={t('adjustments.effects.facialRefineSwapCancel')}
              onClick={onCancelChoice}
            >
              <X size={14} />
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
