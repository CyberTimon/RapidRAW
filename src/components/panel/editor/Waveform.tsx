import { useState, useEffect, useRef, memo } from 'react';
import { motion, AnimatePresence, LayoutGroup } from 'framer-motion';
import { AlertOctagon, ScanFace } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { DisplayMode } from '../../../utils/adjustments';
import { useEditorStore } from '../../../store/useEditorStore';
import { SkinScopeStats } from '../../../types/editor';
import { formatSkinDeviation } from '../../../utils/skinTone';

interface WaveformProps {
  hasWaveform: boolean;
  hasHistogram: boolean;
  displayMode: string;
  setDisplayMode: (mode: string) => void;
  showClipping?: boolean;
  onToggleClipping?: () => void;
  isVectorscopeSkin?: boolean;
  onToggleVectorscopeSkin?: () => void;
  skinStats?: SkinScopeStats | null;
  theme?: string;
}

const SkinScopeReadout = memo(({ stats }: { stats: SkinScopeStats | null | undefined }) => {
  const { t } = useTranslation();
  return (
    <div className="absolute top-1.5 left-2 z-20 pointer-events-none text-[10px] leading-tight font-medium text-white/80 drop-shadow">
      <div className="text-[#ffbe8c]">{t('ui.waveform.skin.label')}</div>
      {stats ? (
        <>
          <div>{formatSkinDeviation(stats.deviation, t)}</div>
          {!stats.fromMask && <div className="text-white/50">{t('ui.waveform.skin.guessed')}</div>}
        </>
      ) : (
        <div className="text-white/50">{t('ui.waveform.skin.none')}</div>
      )}
    </div>
  );
});

const modeButtons = [
  {
    mode: DisplayMode.Luma,
    label: 'L',
    tooltip: 'ui.waveform.tooltips.luma',
    bgClass: 'bg-accent',
    textActiveClass: 'text-button-text',
  },
  {
    mode: DisplayMode.Rgb,
    label: 'RGB',
    tooltip: 'ui.waveform.tooltips.rgb',
    bgClass: 'bg-accent',
    textActiveClass: 'text-button-text',
  },
  {
    mode: DisplayMode.Parade,
    label: 'P',
    tooltip: 'ui.waveform.tooltips.parade',
    bgClass: 'bg-accent',
    textActiveClass: 'text-button-text',
  },
  {
    mode: DisplayMode.Vectorscope,
    label: 'V',
    tooltip: 'ui.waveform.tooltips.vectorscope',
    bgClass: 'bg-accent',
    textActiveClass: 'text-button-text',
  },
  {
    mode: DisplayMode.Histogram,
    label: 'H',
    tooltip: 'ui.waveform.tooltips.histogram',
    bgClass: 'bg-accent',
    textActiveClass: 'text-button-text',
  },
] as const;

const SdrWhiteMarker = memo(({ horizontal }: { horizontal: boolean }) => {
  const sdrWhite = useEditorStore((state) => state.scopeWhite);
  if (sdrWhite >= 0.999) return null;
  const labelClass = 'absolute text-[9px] leading-none font-medium text-white/60';
  return horizontal ? (
    <div
      className="absolute inset-x-0 z-20 border-t border-dashed border-white/40"
      style={{ top: `${(1 - sdrWhite) * 100}%` }}
    >
      <span className={`${labelClass} right-1 bottom-1`}>HDR</span>
    </div>
  ) : (
    <div
      className="absolute inset-y-0 z-20 border-l border-dashed border-white/40"
      style={{ left: `${sdrWhite * 100}%` }}
    >
      <span className={`${labelClass} left-1 top-1`}>HDR</span>
    </div>
  );
});

const HistogramView = memo(() => {
  const histogram: any = useEditorStore((state) => state.histogram);
  if (!histogram || !histogram.red || !histogram.green || !histogram.blue) return null;

  const redMax = Math.max(...(histogram.red || [0]));
  const greenMax = Math.max(...(histogram.green || [0]));
  const blueMax = Math.max(...(histogram.blue || [0]));
  const globalMax = Math.max(redMax, greenMax, blueMax, 1);

  const getFill = (data: number[]) => {
    const pathData = data.map((val, i) => `${(i / 255) * 255},${255 - (val / globalMax) * 255}`).join(' L');
    return `M0,255 L${pathData} L255,255 Z`;
  };

  const getLine = (data: number[]) => {
    return 'M' + data.map((val, i) => `${(i / 255) * 255},${255 - (val / globalMax) * 255}`).join(' L');
  };

  const channels = [
    { key: 'red', color: '#FF6B6B', data: histogram.red },
    { key: 'green', color: '#6BCB77', data: histogram.green },
    { key: 'blue', color: '#4D96FF', data: histogram.blue },
  ];

  return (
    <svg
      viewBox="0 0 255 255"
      className="w-full h-full overflow-visible pointer-events-none"
      preserveAspectRatio="none"
    >
      {channels.map((ch) => {
        if (!ch.data || ch.data.length === 0) return null;
        return (
          <g key={ch.key} style={{ mixBlendMode: 'lighten' }}>
            <path d={getFill(ch.data)} fill={ch.color} fillOpacity={0.4} />
            <path
              d={getLine(ch.data)}
              fill="none"
              stroke={ch.color}
              strokeWidth={1.5}
              strokeOpacity={1.8}
              vectorEffect="non-scaling-stroke"
              strokeLinejoin="round"
            />
          </g>
        );
      })}
    </svg>
  );
});

const FakeHistogramLoader = () => {
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    let animationFrameId: number;
    let time = 0;
    let lastTime = 0;

    const ANIMATION_SPEED = 1.0;

    const render = (currentTime: number) => {
      if (lastTime === 0) lastTime = currentTime;

      let dt = (currentTime - lastTime) / 1000;
      lastTime = currentTime;

      if (dt > 0.05) dt = 0.05;

      time += dt * ANIMATION_SPEED;

      ctx.clearRect(0, 0, 256, 256);
      ctx.globalCompositeOperation = 'screen';

      const drawChannel = (
        color: string,
        strokeColor: string,
        offset: number,
        amplitude: number,
        phaseSpeed: number,
      ) => {
        ctx.beginPath();
        ctx.moveTo(0, 256);
        for (let x = 0; x <= 256; x += 4) {
          const noise = Math.sin(x * 0.2 + time * phaseSpeed * 2) * 0.5;
          const wave = Math.sin(x * 0.03 + time * phaseSpeed + offset) * amplitude;

          const baseHeight = 1;

          const y = 256 - baseHeight - Math.max(0, wave + noise);
          ctx.lineTo(x, y);
        }
        ctx.lineTo(256, 256);
        ctx.fillStyle = color;
        ctx.fill();
        ctx.strokeStyle = strokeColor;
        ctx.lineWidth = 1;
        ctx.stroke();
      };

      drawChannel('rgba(255, 107, 107, 0.55)', 'rgba(255, 107, 107, 0.3)', 0, 5, 0.8);
      drawChannel('rgba(107, 203, 119, 0.55)', 'rgba(107, 203, 119, 0.3)', 2, 4, -1.0);
      drawChannel('rgba(77, 150, 255, 0.55)', 'rgba(77, 150, 255, 0.3)', 4, 6, 0.6);

      animationFrameId = requestAnimationFrame(render);
    };

    animationFrameId = requestAnimationFrame(render);
    return () => cancelAnimationFrame(animationFrameId);
  }, []);

  return <canvas ref={canvasRef} width={256} height={256} className="w-full h-full opacity-60" />;
};

const useBitmapCanvas = (canvasRef: React.RefObject<HTMLCanvasElement | null>, bitmap: ImageBitmap | null) => {
  useEffect(() => {
    if (!bitmap || !canvasRef.current) return;

    const ctx = canvasRef.current.getContext('2d');
    if (!ctx) return;

    ctx.imageSmoothingEnabled = false;
    ctx.clearRect(0, 0, canvasRef.current.width, canvasRef.current.height);
    ctx.drawImage(bitmap, 0, 0);
  }, [bitmap, canvasRef]);
};

const WAVEFORM_PLANES: Partial<Record<DisplayMode, 'rgb' | 'luma' | 'parade' | 'vectorscope'>> = {
  [DisplayMode.Rgb]: 'rgb',
  [DisplayMode.Luma]: 'luma',
  [DisplayMode.Parade]: 'parade',
  [DisplayMode.Vectorscope]: 'vectorscope',
};

const WaveformCanvas = ({ mode, isVectorscope }: { mode: DisplayMode; isVectorscope: boolean }) => {
  const plane = WAVEFORM_PLANES[mode];
  const bitmap = useEditorStore((state) => (plane && state.waveform ? state.waveform[plane] : null));
  const width = useEditorStore((state) => state.waveform?.width || 256);
  const height = useEditorStore((state) => state.waveform?.height || 256);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  useBitmapCanvas(canvasRef, bitmap);

  return (
    <canvas
      ref={canvasRef}
      width={width}
      height={height}
      className={`w-full h-full ${isVectorscope ? 'object-contain' : ''}`}
    />
  );
};

const FakeWaveformLoader = ({ mode }: { mode: string }) => {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const lastTimeRef = useRef<number>(0);
  const spawnAccumulatorRef = useRef<number>(0);

  const MAX_PARTICLES = 10000;
  const particles = useRef(
    Array.from({ length: MAX_PARTICLES }, () => ({
      x: 0,
      y: 0,
      targetX: 0,
      targetY: 0,
      life: 0,
      maxLife: 1,
      r: 255,
      g: 255,
      b: 255,
      active: false,
    })),
  ).current;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d', { alpha: true });
    if (!ctx) return;

    const WIDTH = 256;
    const HEIGHT = 256;
    canvas.width = WIDTH;
    canvas.height = HEIGHT;

    particles.forEach((p) => (p.active = false));
    lastTimeRef.current = 0;
    spawnAccumulatorRef.current = 0;
    let isPrewarmed = false;

    const imgData = ctx.createImageData(WIDTH, HEIGHT);
    const data = imgData.data;

    const gridBuffer = new Uint8ClampedArray(WIDTH * HEIGHT * 4);
    if (mode === DisplayMode.Vectorscope) {
      for (let py = 0; py < HEIGHT; py++) {
        for (let px = 0; px < WIDTH; px++) {
          const dx = px - 128.0;
          const dy = 128.0 - py;
          const min_d = Math.min(Math.abs(dx), Math.abs(dy));
          const dist = Math.sqrt(dx * dx + dy * dy);
          const off = (py * WIDTH + px) * 4;

          if (min_d <= 1.0) {
            const alpha = Math.max(0, 40.0 - min_d * 30.0);
            gridBuffer[off] = 255;
            gridBuffer[off + 1] = 255;
            gridBuffer[off + 2] = 255;
            gridBuffer[off + 3] = alpha;
          } else if (Math.abs(dist - 127.0) < 0.8 || Math.abs(dist - 64.0) < 0.8) {
            gridBuffer[off] = 255;
            gridBuffer[off + 1] = 255;
            gridBuffer[off + 2] = 255;
            gridBuffer[off + 3] = 15;
          } else if (dx < 0.0 && dy > 0.0 && Math.abs(dy + 1.53 * dx) < 1.0) {
            gridBuffer[off] = 255;
            gridBuffer[off + 1] = 200;
            gridBuffer[off + 2] = 150;
            gridBuffer[off + 3] = 120;
          }
        }
      }
    }

    let animationFrameId: number;

    const render = (time: number) => {
      if (lastTimeRef.current === 0) lastTimeRef.current = time;
      let dt = (time - lastTimeRef.current) / 1000;
      lastTimeRef.current = time;

      if (dt > 0.05) dt = 0.05;

      let frameDt = dt;

      if (!isPrewarmed) {
        frameDt = 0.5;
        isPrewarmed = true;
      }

      data.set(gridBuffer);

      const SPAWN_RATE = 1000;
      spawnAccumulatorRef.current += SPAWN_RATE * frameDt;

      const dotsToSpawn = Math.floor(spawnAccumulatorRef.current);
      if (dotsToSpawn > 0) {
        spawnAccumulatorRef.current -= dotsToSpawn;
        let spawnedCount = 0;

        for (let i = 0; i < MAX_PARTICLES && spawnedCount < dotsToSpawn; i++) {
          const p = particles[i];
          if (!p.active) {
            p.active = true;

            if (mode !== DisplayMode.Vectorscope) {
              p.x = Math.random() * WIDTH;
              p.targetX = p.x;

              p.y = HEIGHT - Math.random() * 2;

              const isPot = Math.random() < 0.4;

              if (isPot) {
                p.targetY = HEIGHT - Math.random() * 6;
              } else {
                const randomCurve = Math.pow(Math.random(), 1.2);
                p.targetY = HEIGHT - randomCurve * HEIGHT;
              }

              if (mode === DisplayMode.Parade) {
                const section = Math.floor((p.x / WIDTH) * 3);
                if (section === 0) {
                  p.r = 255;
                  p.g = 70;
                  p.b = 70;
                } else if (section === 1) {
                  p.r = 70;
                  p.g = 255;
                  p.b = 70;
                } else {
                  p.r = 70;
                  p.g = 150;
                  p.b = 255;
                }
              } else if (mode === DisplayMode.Rgb) {
                const rand = Math.random();
                if (rand > 0.85) {
                  p.r = 255;
                  p.g = 80;
                  p.b = 80;
                } else if (rand > 0.7) {
                  p.r = 80;
                  p.g = 255;
                  p.b = 80;
                } else if (rand > 0.55) {
                  p.r = 80;
                  p.g = 150;
                  p.b = 255;
                } else {
                  p.r = 255;
                  p.g = 255;
                  p.b = 255;
                }
              } else {
                p.r = 255;
                p.g = 255;
                p.b = 255;
              }
            }

            const life = Math.random() * 5.0 + 8.0;
            p.life = life;
            p.maxLife = life;

            spawnedCount++;
          }
        }
      }

      const speedMultiplier = 1;
      const interpolation = 1 - Math.exp(-speedMultiplier * frameDt);

      for (let i = 0; i < MAX_PARTICLES; i++) {
        const p = particles[i];
        if (p.active) {
          p.life -= frameDt;

          if (p.life <= 0) {
            p.active = false;
            continue;
          }

          p.x += (p.targetX - p.x) * interpolation;
          p.y += (p.targetY - p.y) * interpolation;

          const lifeRatio = p.life / p.maxLife;

          let opacity = 1.0;
          if (lifeRatio > 0.8) {
            opacity = (1 - lifeRatio) / 0.12;
          } else if (lifeRatio < 0.2) {
            opacity = lifeRatio / 0.2;
          }

          const alpha = opacity * 0.18;

          const px = Math.floor(p.x);
          const py = Math.floor(p.y);

          for (let dy = 0; dy < 3; dy++) {
            for (let dx = 0; dx < 1.5; dx++) {
              const cx = px + dx;
              const cy = py + dy;

              if (cx >= 0 && cx < WIDTH && cy >= 0 && cy < HEIGHT) {
                const idx = (cy * WIDTH + cx) * 4;
                data[idx] = Math.min(255, data[idx] + p.r * alpha);
                data[idx + 1] = Math.min(255, data[idx + 1] + p.g * alpha);
                data[idx + 2] = Math.min(255, data[idx + 2] + p.b * alpha);
                data[idx + 3] = Math.min(255, data[idx + 3] + alpha * 255);
              }
            }
          }
        }
      }

      ctx.putImageData(imgData, 0, 0);
      animationFrameId = requestAnimationFrame(render);
    };

    animationFrameId = requestAnimationFrame(render);

    return () => cancelAnimationFrame(animationFrameId);
  }, [mode, particles]);

  return (
    <canvas ref={canvasRef} className={`w-full h-full ${mode === DisplayMode.Vectorscope ? 'object-contain' : ''}`} />
  );
};

function Waveform({
  hasWaveform,
  hasHistogram,
  displayMode,
  setDisplayMode,
  showClipping,
  onToggleClipping,
  isVectorscopeSkin = false,
  onToggleVectorscopeSkin,
  skinStats,
  theme,
}: WaveformProps) {
  const { t } = useTranslation();
  const [isHovered, setIsHovered] = useState(false);
  const hoverTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const isLightTheme = theme ? ['light', 'snow', 'arctic'].includes(theme) : false;
  const isHistogram = displayMode === DisplayMode.Histogram;
  const isVectorscope = displayMode === DisplayMode.Vectorscope;
  const isReady = isHistogram ? hasHistogram : hasWaveform;
  const hadDataOnMount = useRef(isReady);

  const handleMouseEnter = () => {
    hoverTimeoutRef.current = setTimeout(() => {
      setIsHovered(true);
    }, 250);
  };

  const handleMouseLeave = () => {
    if (hoverTimeoutRef.current) {
      clearTimeout(hoverTimeoutRef.current);
      hoverTimeoutRef.current = null;
    }
    setIsHovered(false);
  };

  useEffect(() => {
    return () => {
      if (hoverTimeoutRef.current) {
        clearTimeout(hoverTimeoutRef.current);
      }
    };
  }, []);

  const baseButtonClass =
    'relative grow text-center px-1.5 py-1 text-xs rounded-lg font-medium transition-colors duration-150';
  const inactiveButtonClass = 'text-text-primary hover:bg-bg-tertiary';

  const isLoaderMode = [
    DisplayMode.Luma,
    DisplayMode.Rgb,
    DisplayMode.Parade,
    DisplayMode.Vectorscope,
    DisplayMode.Histogram,
  ].includes(displayMode as DisplayMode);

  return (
    <div
      className="relative w-full h-full bg-surface rounded-lg overflow-hidden border-border-color shadow-inner"
      onMouseEnter={handleMouseEnter}
      onMouseLeave={handleMouseLeave}
    >
      <div
        className="absolute inset-0 z-0 pointer-events-none"
        style={{
          isolation: 'isolate',
          filter: isLightTheme ? 'invert(1) hue-rotate(180deg)' : 'none',
          transition: 'filter 0.3s ease',
        }}
      >
        <AnimatePresence initial={!hadDataOnMount.current} mode="sync">
          {isReady ? (
            isHistogram ? (
              <motion.div
                key="waveform-histogram"
                initial={{ opacity: 0, scaleY: 0 }}
                animate={{ opacity: 1, scaleY: 1 }}
                exit={{ opacity: 0, scaleY: 0 }}
                transition={{
                  duration: 0.5,
                  ease: [0.22, 1, 0.36, 1],
                  opacity: { duration: 0.4 },
                }}
                style={{ transformOrigin: 'bottom' }}
                className="absolute inset-0 z-10"
              >
                <HistogramView />
              </motion.div>
            ) : (
              <motion.div
                key={`waveform-canvas-${displayMode}`}
                initial={{ opacity: 0, ...(isVectorscope ? {} : { scaleY: 0 }) }}
                animate={{ opacity: 1, ...(isVectorscope ? {} : { scaleY: 1 }) }}
                exit={{ opacity: 0, ...(isVectorscope ? {} : { scaleY: 0 }) }}
                transition={{
                  duration: 0.5,
                  ease: [0.22, 1, 0.36, 1],
                  opacity: { duration: 0.4 },
                }}
                style={{ transformOrigin: 'bottom' }}
                className="absolute inset-0 z-10"
              >
                <WaveformCanvas mode={displayMode as DisplayMode} isVectorscope={isVectorscope} />
              </motion.div>
            )
          ) : isLoaderMode ? (
            <motion.div
              key={`waveform-loader-${displayMode}`}
              initial={{ opacity: 0 }}
              animate={{
                opacity: 1,
                transition: { duration: 0.6, ease: 'easeOut' },
              }}
              exit={{
                opacity: 0,
                transition: { duration: 0.2, ease: 'easeIn' },
              }}
              className="absolute inset-0 pointer-events-none z-0"
            >
              {isHistogram ? <FakeHistogramLoader /> : <FakeWaveformLoader mode={displayMode} />}
            </motion.div>
          ) : null}
        </AnimatePresence>
        {isReady && !isVectorscope && <SdrWhiteMarker horizontal={!isHistogram} />}
      </div>
      {isVectorscope && isVectorscopeSkin && <SkinScopeReadout stats={skinStats} />}

      <AnimatePresence>
        {isHovered && (
          <motion.div
            initial={{ opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 8 }}
            transition={{ duration: 0.15, ease: 'easeOut' }}
            className="absolute inset-x-0 bottom-0 p-2 pt-6 bg-linear-to-t from-black/80 to-transparent flex justify-center z-20"
          >
            <motion.div
              initial={{ opacity: 0, scale: 0.95 }}
              animate={{ opacity: 1, scale: 1 }}
              exit={{ opacity: 0, scale: 0.95 }}
              transition={{ duration: 0.1, ease: 'easeOut', delay: 0.05 }}
              className="flex items-center justify-center gap-1 p-1 bg-surface/90 backdrop-blur-md rounded-lg w-full shadow-lg border border-white/5"
            >
              {onToggleClipping && (
                <>
                  <button
                    onClick={onToggleClipping}
                    data-tooltip={
                      showClipping ? t('ui.waveform.tooltips.hideClipping') : t('ui.waveform.tooltips.showClipping')
                    }
                    className={`relative flex items-center justify-center w-7 h-7 shrink-0 rounded-lg transition-colors duration-150 ${
                      showClipping ? 'bg-accent text-button-text' : 'text-text-primary hover:bg-bg-tertiary'
                    }`}
                  >
                    <AlertOctagon size={14} />
                  </button>
                  <div className="w-px h-5 bg-white/20 mx-1 shrink-0"></div>
                </>
              )}
              {isVectorscope && onToggleVectorscopeSkin && (
                <button
                  onClick={onToggleVectorscopeSkin}
                  data-tooltip={t('ui.waveform.tooltips.skinTone')}
                  className={`relative flex items-center justify-center w-7 h-7 shrink-0 rounded-lg transition-colors duration-150 ${
                    isVectorscopeSkin ? 'bg-accent text-button-text' : 'text-text-primary hover:bg-bg-tertiary'
                  }`}
                >
                  <ScanFace size={14} />
                </button>
              )}

              <LayoutGroup>
                {modeButtons.map(({ mode, label, tooltip, bgClass, textActiveClass }) => (
                  <button
                    key={mode}
                    onClick={() => setDisplayMode(mode)}
                    data-tooltip={t(tooltip)}
                    className={`${baseButtonClass} ${displayMode === mode ? textActiveClass : inactiveButtonClass}`}
                  >
                    {displayMode === mode && (
                      <motion.div
                        layoutId="waveform-mode-indicator"
                        className={`absolute inset-0 ${bgClass} rounded-lg`}
                        transition={{ type: 'spring', bounce: 0.2, duration: 0.4 }}
                      />
                    )}
                    <span className="relative z-10">{label}</span>
                  </button>
                ))}
              </LayoutGroup>
            </motion.div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

export default memo(Waveform);
