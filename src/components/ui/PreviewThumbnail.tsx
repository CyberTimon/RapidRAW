import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ImageOff, Loader2 } from 'lucide-react';
import { Invokes } from '../../types/invokes';

interface ImageLayer {
  id: string;
  url: string;
  opacity: number;
}

export const isPreviewInterrupted = (error: unknown) =>
  String(error).includes('No original image loaded') || String(error).includes('cancelled');

export const renderPreviewUrl = async (jsAdjustments: unknown) => {
  const imageData: Uint8Array = await invoke(Invokes.GeneratePresetPreview, { jsAdjustments });
  return URL.createObjectURL(new Blob([new Uint8Array(imageData)], { type: 'image/jpeg' }));
};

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

interface PreviewThumbnailProps {
  alt: string;
  children?: ReactNode;
  tooltip?: string;
  url?: string | null;
}

export default function PreviewThumbnail({ alt, children, tooltip, url }: PreviewThumbnailProps) {
  return (
    <div
      className="w-20 h-14 bg-bg-tertiary rounded-md flex items-center justify-center shrink-0 relative overflow-hidden"
      data-tooltip={tooltip}
    >
      {url ? (
        <PreviewImage src={url} alt={alt} />
      ) : url === null ? (
        <ImageOff size={20} className="text-text-secondary" />
      ) : (
        <Loader2 size={20} className="animate-spin text-text-secondary" />
      )}
      {children}
    </div>
  );
}
