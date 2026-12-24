import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ask } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import { useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { videoKind } from '../store/videoIntegration';
import {
  Adjustments,
  BasicAdjustment as Basic,
  ColorAdjustment as Color,
  DetailsAdjustment as Details,
  Effect,
  getActiveTools,
  isToolActive,
} from '../utils/adjustments';
import { useEditorActions } from './useEditorActions';

const controls: Record<string, [string, number, number]> = {
  [Basic.Exposure]: ['basic', -5, 5],
  [Basic.Contrast]: ['basic', -100, 100],
  [Basic.Highlights]: ['basic', -100, 100],
  [Basic.Shadows]: ['basic', -100, 100],
  [Basic.Whites]: ['basic', -100, 100],
  [Basic.Blacks]: ['basic', -100, 100],
  [Color.Temperature]: ['whiteBalance', -100, 100],
  [Color.Tint]: ['whiteBalance', -100, 100],
  [Color.Vibrance]: ['colorPresence', -100, 100],
  [Color.Saturation]: ['colorPresence', -100, 100],
  [Details.Clarity]: ['presence', -100, 100],
  [Details.Dehaze]: ['presence', -100, 100],
  [Effect.VignetteAmount]: ['vignette', -100, 100],
  [Effect.GrainAmount]: ['grain', 0, 100],
};

type Request = {
  id: string;
  expires: number;
  action: 'current' | 'adjust' | 'compare';
  revision: string | null;
  adjustments: Record<string, number> | null;
};

const readable = (a: Adjustments) => {
  const tools = getActiveTools(a);
  return Object.fromEntries(
    Object.entries(controls)
      .filter(
        ([key, [tool]]) =>
          isToolActive(tools, tool) && !(a.whiteBalance && tool === 'whiteBalance') && Number.isFinite(a[key]),
      )
      .map(([key]) => [key, a[key]]),
  );
};

export function useMoPhoto() {
  const { t } = useTranslation();
  const { setAdjustments, toggleCompare } = useEditorActions();
  const [photo, setPhoto] = useState<string | null>(null);
  const toggle = useCallback(() => {
    const path = useEditorStore.getState().selectedImage?.path;
    if (path) setPhoto((current) => (current ? null : path));
  }, []);

  useEffect(() => {
    if (!photo) return;
    let stopped = false;
    let timer: number | undefined;
    let version = crypto.randomUUID();
    let previous = useEditorStore.getState().adjustments;

    const valid = () => {
      const s = useEditorStore.getState();
      return (
        !stopped &&
        useUIStore.getState().activeView === 'editor' &&
        videoKind() === 'none' &&
        s.selectedImage?.path === photo &&
        s.selectedImage.isReady &&
        !s.isSliderDragging
      );
    };
    const disconnect = () => {
      stopped = true;
      window.clearTimeout(timer);
      setPhoto(null);
    };
    const off = useEditorStore.subscribe((state) => {
      if (state.selectedImage?.path !== photo) disconnect();
      if (previous !== state.adjustments) {
        previous = state.adjustments;
        version = crypto.randomUUID();
      }
    });
    const leave = useUIStore.subscribe((state) => {
      if (state.activeView !== 'editor') disconnect();
    });
    const name = photo.split(/[\\/]/).pop();
    const process = async (request: Request) => {
      const { action, expires, revision, adjustments } = request;
      const fresh = () => valid() && expires > Date.now() && expires <= Date.now() + 120000;
      if (!fresh()) return { error: 'expired_or_busy' };
      const current = readable(previous);
      if (action === 'current') return { name, revision: version, adjustments: current };
      if (revision !== version) return { error: 'changed' };
      if (action === 'compare') {
        toggleCompare();
        const state = useEditorStore.getState();
        return { name, comparing: state.showOriginal || state.compareView !== 'off' };
      }
      if (action !== 'adjust' || !adjustments || !Object.keys(adjustments).length) return { error: 'invalid' };
      const lines = [];
      for (const [key, value] of Object.entries(adjustments)) {
        if (!Object.hasOwn(current, key)) return { error: 'unsupported_control' };
        const [, min, max] = controls[key];
        if (!Number.isFinite(value) || value < min || value > max) return { error: 'out_of_range' };
        lines.push(key + '   ' + current[key] + ' → ' + value);
      }
      if (!(await ask([name, '', ...lines].join('\n'), { title: t('contextMenus.editor.moPhotoApply') }))) {
        return { error: 'declined' };
      }
      if (!fresh() || revision !== version) return { error: 'changed_or_expired' };
      setAdjustments(adjustments, 'MoPhoto');
      return { name, revision: version, adjustments: readable(useEditorStore.getState().adjustments) };
    };

    const poll = async () => {
      try {
        if (valid()) {
          const request = await invoke<Request | null>('mophoto_take', { photo });
          if (request && !stopped) {
            const result = await process(request);
            await invoke('mophoto_reply', { photo, id: request.id, result });
          }
        }
        if (!stopped) timer = window.setTimeout(poll, 650);
      } catch (error) {
        if (!stopped) {
          toast.error('MoPhoto · ' + String(error));
          disconnect();
        }
      }
    };
    timer = window.setTimeout(poll, 0);
    return () => {
      stopped = true;
      off();
      leave();
      window.clearTimeout(timer);
    };
  }, [photo, setAdjustments, toggleCompare, t]);

  return { connected: Boolean(photo), toggle };
}
