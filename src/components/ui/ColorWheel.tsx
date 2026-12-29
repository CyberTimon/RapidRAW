import { useState, useRef, useEffect } from 'react';
import Slider from './Slider';
import Wheel from '@uiw/react-color-wheel';
import { ColorResult, HsvaColor, hsvaToHex } from '@uiw/color-convert';
import { Sun } from 'lucide-react';
import { HueSatLum } from '../../utils/adjustments';
import { motion, AnimatePresence } from 'framer-motion';
import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import Text from './Text';
import { useCtrlClickMenuGuard } from '../../hooks/useCtrlClickMenuGuard';
import { useLiveValues } from '../../context/SliderKeyframeContext';
import { TextColors, TextVariants } from '../../types/typography';

interface ColorWheelProps {
  defaultValue: HueSatLum;
  label: string;
  onChange(hsl: HueSatLum): void;
  value: HueSatLum;
  onDragStateChange?: (isDragging: boolean) => void;
  isExpanded?: boolean;
  liveKey?: string;
}

const ColorWheel = ({
  defaultValue = { hue: 0, saturation: 0, luminance: 0 },
  label,
  onChange,
  value,
  onDragStateChange,
  isExpanded = false,
  liveKey,
}: ColorWheelProps) => {
  const { t } = useTranslation();
  const effectiveValue = { ...defaultValue, ...value };
  const sizerRef = useRef<HTMLDivElement>(null);
  const [wheelSize, setWheelSize] = useState(0);
  const containerRef = useRef<HTMLDivElement>(null);
  const [isWheelDragging, setIsWheelDragging] = useState(false);
  const [isSliderDragging, setIsSliderDragging] = useState(false);
  const [isLabelHovered, setIsLabelHovered] = useState(false);
  const modifierState = useRef({ ctrl: false, shift: false });
  const ctrlClickMenuGuard = useCtrlClickMenuGuard();

  const isDragging = isWheelDragging || isSliderDragging;
  const [liveHue, liveSaturation, liveLuminance] = useLiveValues(
    liveKey ? [`${liveKey}.hue`, `${liveKey}.saturation`, `${liveKey}.luminance`] : null,
    isDragging,
  );
  const hue = liveHue ?? effectiveValue.hue;
  const saturation = liveSaturation ?? effectiveValue.saturation;
  const luminance = liveLuminance ?? effectiveValue.luminance;

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      modifierState.current = {
        ctrl: e.ctrlKey,
        shift: e.shiftKey,
      };
    };

    const handleKeyUp = (e: KeyboardEvent) => {
      modifierState.current = {
        ctrl: e.ctrlKey,
        shift: e.shiftKey,
      };
    };

    window.addEventListener('keydown', handleKeyDown);
    window.addEventListener('keyup', handleKeyUp);

    return () => {
      window.removeEventListener('keydown', handleKeyDown);
      window.removeEventListener('keyup', handleKeyUp);
    };
  }, []);

  useEffect(() => {
    const observer = new ResizeObserver((entries) => {
      if (entries[0]) {
        const width = entries[0].contentRect.width;
        if (width > 0) {
          setWheelSize(width);
        }
      }
    });

    const currentSizer = sizerRef.current;
    if (currentSizer) {
      observer.observe(currentSizer);
    }

    return () => {
      if (currentSizer) {
        observer.unobserve(currentSizer);
      }
    };
  }, []);

  useEffect(() => {
    const handleInteractionEnd = () => {
      setIsWheelDragging(false);
      onDragStateChange?.(isSliderDragging);
    };
    if (isWheelDragging) {
      window.addEventListener('mouseup', handleInteractionEnd);
      window.addEventListener('touchend', handleInteractionEnd);
    }
    return () => {
      window.removeEventListener('mouseup', handleInteractionEnd);
      window.removeEventListener('touchend', handleInteractionEnd);
    };
  }, [isWheelDragging, isSliderDragging, onDragStateChange]);

  useEffect(() => {
    onDragStateChange?.(isDragging);
  }, [isDragging, onDragStateChange]);

  const handleWheelChange = (color: ColorResult) => {
    const { ctrl, shift } = modifierState.current;
    const newValues = { ...effectiveValue };

    if (ctrl && !shift) {
      newValues.hue = color.hsva.h;
      newValues.saturation = saturation;
    } else if (shift && !ctrl) {
      let newSaturation = color.hsva.s;

      const hueDelta = Math.abs(color.hsva.h - hue);

      if (hueDelta > 30) {
        newSaturation = 0;
      }

      newSaturation = Math.max(0, Math.min(100, newSaturation));

      newValues.saturation = newSaturation;
      newValues.hue = hue;
    } else {
      newValues.hue = color.hsva.h;
      newValues.saturation = color.hsva.s;
    }

    onChange(newValues);
  };

  const handleHueChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    onChange({ ...effectiveValue, hue: parseFloat(e.target.value) });
  };

  const handleSaturationChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    onChange({ ...effectiveValue, saturation: parseFloat(e.target.value) });
  };

  const handleLumChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    onChange({ ...effectiveValue, luminance: parseFloat(e.target.value) });
  };

  const handleReset = () => {
    onChange(defaultValue);
  };

  const handleDragStart = () => {
    onDragStateChange?.(true);
    setIsWheelDragging(true);
  };

  const hsva: HsvaColor = { h: hue, s: saturation, v: 100, a: 1 };
  const hexColor = hsvaToHex(hsva);

  const pointerSize = isWheelDragging ? 14 : 12;
  const pointerOffset = pointerSize / 2;

  const satWrapperStyle = { '--cg-hue': hue } as React.CSSProperties;
  const lumWrapperStyle = {
    '--cg-hue': hue,
    '--cg-sat': `${saturation}%`,
  } as React.CSSProperties;

  return (
    <div className="relative flex flex-col items-center gap-1" ref={containerRef}>
      <div
        className="relative cursor-pointer h-5 w-full mb-1 overflow-hidden"
        onClick={handleReset}
        onDoubleClick={handleReset}
        onMouseEnter={() => setIsLabelHovered(true)}
        onMouseLeave={() => setIsLabelHovered(false)}
      >
        <Text
          variant={TextVariants.label}
          className={`absolute inset-0 flex items-center justify-center whitespace-nowrap select-none transition-opacity duration-200 ease-in-out ${
            !isDragging && !isLabelHovered ? 'opacity-100' : 'opacity-0'
          }`}
        >
          {label}
        </Text>

        <Text
          variant={TextVariants.label}
          color={TextColors.primary}
          className={`absolute inset-0 flex items-center justify-center whitespace-nowrap select-none transition-opacity duration-200 ease-in-out ${
            !isDragging && isLabelHovered ? 'opacity-100' : 'opacity-0'
          }`}
        >
          {t('ui.colorWheel.reset')}
        </Text>

        <Text
          as="div"
          variant={TextVariants.label}
          className={`absolute inset-0 flex items-center justify-center gap-2 whitespace-nowrap select-none transition-opacity duration-200 ease-in-out ${
            isDragging ? 'opacity-100' : 'opacity-0'
          }`}
        >
          <div className="flex items-center tabular-nums">
            <span className="font-bold">{t('ui.colorWheel.hueAbbreviation')}</span>
            <span className="w-8 text-right">{Math.round(hue)}&deg;</span>
          </div>

          <div className="flex items-center tabular-nums">
            <span className="font-bold">{t('ui.colorWheel.saturationAbbreviation')}</span>
            <span className="w-6 text-right">{Math.round(saturation)}</span>
          </div>
        </Text>
      </div>

      <div ref={sizerRef} className="relative w-full aspect-square rounded-full">
        {wheelSize > 0 && (
          <div
            className="absolute inset-0 rounded-full cursor-pointer"
            onDoubleClick={handleReset}
            {...ctrlClickMenuGuard}
            onMouseDownCapture={handleDragStart}
            onTouchStartCapture={handleDragStart}
          >
            <Wheel
              color={hsva}
              height={wheelSize}
              onChange={handleWheelChange}
              angle={0}
              pointer={({ style }) => (
                <div style={{ ...style, zIndex: 1 }}>
                  <div
                    style={{
                      backgroundColor: saturation > 5 ? hexColor : 'transparent',
                      border: '2px solid white',
                      borderRadius: '50%',
                      boxShadow: '0 0 2px rgba(0,0,0,0.5)',
                      height: pointerSize,
                      width: pointerSize,
                      transform: `translate(-${pointerOffset}px, -${pointerOffset}px)`,
                      transition: 'width 150ms ease-out, height 150ms ease-out, transform 150ms ease-out',
                    }}
                  />
                </div>
              )}
              style={{ borderRadius: '50%' }}
              width={wheelSize}
            />
          </div>
        )}
      </div>

      <AnimatePresence initial={false}>
        {isExpanded && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{
              height: 'auto',
              opacity: 1,
              transitionEnd: { overflow: 'visible' },
            }}
            exit={{ height: 0, opacity: 0, overflow: 'hidden' }}
            transition={{ duration: 0.2 }}
            className="w-full flex flex-col gap-1"
          >
            <div className="w-full">
              <Slider
                defaultValue={defaultValue.hue}
                label={t('ui.colorWheel.hue')}
                max={360}
                min={0}
                onChange={handleHueChange}
                onDragStateChange={setIsSliderDragging}
                animateValueChanges={liveHue === undefined}
                step={1}
                value={hue}
                trackClassName="cg-hue-gradient"
              />
            </div>

            <div className="w-full" style={satWrapperStyle}>
              <Slider
                fillOrigin="min"
                defaultValue={defaultValue.saturation}
                label={t('ui.colorWheel.saturation')}
                max={100}
                min={0}
                onChange={handleSaturationChange}
                onDragStateChange={setIsSliderDragging}
                animateValueChanges={liveSaturation === undefined}
                step={1}
                value={saturation}
                trackClassName="cg-sat-gradient"
              />
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      <div className={clsx('w-full transition-[margin] duration-200', !isExpanded && '-mt-3')} style={lumWrapperStyle}>
        <Slider
          defaultValue={defaultValue.luminance}
          label={isExpanded ? t('ui.colorWheel.luminance') : <Sun size={16} className="text-text-secondary" />}
          max={100}
          min={-100}
          onChange={handleLumChange}
          onDragStateChange={setIsSliderDragging}
          animateValueChanges={liveLuminance === undefined}
          step={1}
          value={luminance}
          trackClassName="cg-lum-gradient"
        />
      </div>
    </div>
  );
};

export default ColorWheel;
