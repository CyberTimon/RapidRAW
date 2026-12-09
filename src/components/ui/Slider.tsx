import React, { useState, useEffect, useRef, useCallback, useMemo, memo, RefObject } from 'react';
import { useTranslation } from 'react-i18next';
import { GLOBAL_KEYS } from '../../types/ui';
import { useEditorStore } from '../../store/useEditorStore';
import { SPEED_EDIT_ADJUSTMENTS } from '../../utils/adjustments';
import { SpeedEditTarget } from '../../types/editor';
import { FINE_ADJUSTMENT_MULTIPLIER, hasFineAdjustmentModifier } from '../../utils/fineAdjustment';
import { detentHaptic } from '../../utils/haptics';
import { useSliderResetResolver } from '../../context/SliderResetContext';
import { useLiveValues, useSliderKeyframe } from '../../context/SliderKeyframeContext';

export type SliderChangeEvent =
  | React.ChangeEvent<HTMLInputElement>
  | {
      target: {
        value: number | string;
      };
    };

export interface SliderMarker {
  color: string;
  value: number;
}

export interface SliderScale {
  fromPosition(position: number): number;
  toPosition(value: number): number;
}

const LINEAR_SCALE: SliderScale = {
  fromPosition: (position) => position,
  toPosition: (value) => value,
};

interface SliderProps {
  animateValueChanges?: boolean;
  defaultValue?: number;
  disabled?: boolean;
  label: React.ReactNode;
  liveScale?: number;
  markers?: Array<SliderMarker>;
  max: number;
  min: number;
  minLabel?: string;
  onChange(event: SliderChangeEvent): void;
  onDragStateChange?(state: boolean): void;
  onPointerUp?(): void;
  resetKey?: string;
  scale?: SliderScale;
  speedEditId?: string;
  step: number;
  value: number;
  trackClassName?: string;
  fillOrigin?: 'min' | 'default';
  suffix?: string;
}

const DOUBLE_CLICK_THRESHOLD_MS = 150;
const TOUCH_DRAG_THRESHOLD_PX = 10;
const TOUCH_THUMB_HIT_RADIUS_PX = 24;

const getFraction = (value: number, min: number, max: number) => (max !== min ? (value - min) / (max - min) : 0);

const speedEditTargets = new WeakMap<Element, RefObject<SpeedEditTarget | null>>();

const markTruncated = (label: HTMLElement) => {
  if (label.scrollWidth > label.clientWidth) label.dataset.tooltip = label.textContent ?? '';
  else delete label.dataset.tooltip;
};

const truncatedLabels = new ResizeObserver((entries) =>
  entries.forEach((entry) => markTruncated(entry.target as HTMLElement)),
);

export const getSpeedEditTarget = (element: Element) => speedEditTargets.get(element) ?? null;

// Arrow keys adjust the slider under the mouse, so only one handler is active at a time.
let hoveredSliderKeyHandler: ((event: KeyboardEvent) => void) | null = null;

const isEditableTarget = (target: EventTarget | null) =>
  target instanceof HTMLElement &&
  (target.isContentEditable ||
    target instanceof HTMLTextAreaElement ||
    target instanceof HTMLSelectElement ||
    target.closest('[role="listbox"]') !== null ||
    (target instanceof HTMLInputElement && target.type !== 'range'));

if (typeof window !== 'undefined') {
  window.addEventListener(
    'keydown',
    (event) => {
      if (!hoveredSliderKeyHandler || event.defaultPrevented || isEditableTarget(event.target)) return;
      if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
      if (event.ctrlKey || event.metaKey) return;
      hoveredSliderKeyHandler(event);
    },
    true,
  );
}

const getKeyboardStep = (event: KeyboardEvent | React.KeyboardEvent, step: number, min: number, max: number) => {
  const baseStep = (max - min) / step >= 100 ? step * 5 : step;
  if (event.altKey) return step;
  if (event.shiftKey) return baseStep * 4;
  return baseStep;
};

const focusAdjacentSliderInput = (current: HTMLElement, direction: number) => {
  const sliders = Array.from(document.querySelectorAll<HTMLElement>('[data-slider]'));
  const currentIndex = sliders.indexOf(current);
  const candidates = direction > 0 ? sliders.slice(currentIndex + 1) : sliders.slice(0, currentIndex).reverse();
  for (const slider of candidates) {
    const valueLabel = slider.querySelector<HTMLElement>('[data-slider-value]');
    if (valueLabel && valueLabel.offsetParent !== null) {
      valueLabel.click();
      return;
    }
  }
};

const Slider = ({
  animateValueChanges = true,
  defaultValue = 0,
  disabled = false,
  label,
  liveScale = 1,
  markers,
  max,
  min,
  minLabel,
  onChange,
  onDragStateChange = () => {},
  onPointerUp,
  resetKey,
  scale = LINEAR_SCALE,
  speedEditId,
  step = 1,
  value: storedValue,
  trackClassName,
  fillOrigin = 'default',
  suffix = '',
}: SliderProps) => {
  const resolveReset = useSliderResetResolver();
  const resetValue = (resolveReset && resetKey !== undefined ? resolveReset(resetKey) : undefined) ?? defaultValue;
  const keyframes = useSliderKeyframe();
  const keyframe = useMemo(
    () => (keyframes && resetKey !== undefined ? keyframes.render(resetKey) : null),
    [keyframes, resetKey],
  );
  const { t } = useTranslation();
  const [displayValue, setDisplayValue] = useState<number>(storedValue);
  const [isDragging, setIsDragging] = useState(false);
  const animationFrameRef = useRef<number | undefined>(undefined);
  const [isEditing, setIsEditing] = useState(false);
  const [inputValue, setInputValue] = useState<string>(String(storedValue));
  const [liveValue] = useLiveValues(resetKey === undefined ? null : [resetKey], isDragging);
  const isLive = liveValue !== undefined;
  const value = isLive ? liveValue * liveScale : storedValue;
  const position = isLive ? value : displayValue;
  const wasLiveRef = useRef(false);
  const liveEditRef = useRef<number | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const rangeInputRef = useRef<HTMLInputElement | null>(null);
  const [isLabelHovered, setIsLabelHovered] = useState(false);
  const containerRef = useRef<HTMLDivElement>(null);
  const labelRef = useRef<HTMLSpanElement>(null);
  const lastUpTime = useRef(0);
  const lastPointerXRef = useRef<number>(0);
  const accumulatedValueRef = useRef<number>(0);
  const pendingTouchRef = useRef<{
    startX: number;
    startY: number;
    latestX: number;
    startPosition: number;
  } | null>(null);
  const suppressTouchChangeRef = useRef(false);
  const isWheelActivelyChangingRef = useRef(false);
  const wheelTimeoutRef = useRef<number | undefined>(undefined);
  const dragFrameRef = useRef<number | undefined>(undefined);
  const pendingDragValueRef = useRef<number | null>(null);
  const lastEmittedValueRef = useRef<number | null>(null);
  const isDraggingRef = useRef(false);
  const hasReportedDragStateRef = useRef(false);

  useEffect(() => {
    return () => {
      if (wheelTimeoutRef.current !== undefined) {
        window.clearTimeout(wheelTimeoutRef.current);
      }
    };
  }, []);

  const minPosition = scale.toPosition(min);
  const maxPosition = scale.toPosition(max);
  const getPositionFraction = (val: number) => getFraction(scale.toPosition(val), minPosition, maxPosition);

  const fillPercentage = getPositionFraction(position) * 100;
  const originPercentage = useMemo(() => {
    if (fillOrigin === 'min') {
      return 0;
    }
    return getFraction(scale.toPosition(defaultValue), minPosition, maxPosition) * 100;
  }, [fillOrigin, defaultValue, scale, minPosition, maxPosition]);

  const stepStr = String(step);
  const decimalPlaces = stepStr.includes('.') ? stepStr.split('.')[1].length : 0;

  const snapToStep = useCallback(
    (val: number): number => {
      const snapped = Math.round((val - min) / step) * step + min;
      const clamped = Math.max(min, Math.min(max, snapped));
      return parseFloat(clamped.toFixed(decimalPlaces));
    },
    [min, max, step, decimalPlaces],
  );

  const numericValue = isNaN(Number(value)) ? 0 : Number(value);
  const formatValue = (val: number) => (decimalPlaces > 0 && val === 0 ? '0' : val.toFixed(decimalPlaces));
  const valueText = (val: number) => (minLabel !== undefined && val <= min ? minLabel : formatValue(val));

  const onChangeRef = useRef(onChange);
  const snapToStepRef = useRef(snapToStep);
  const rangeRef = useRef({ min: minPosition, max: maxPosition });
  const scaleRef = useRef(scale);

  onChangeRef.current = onChange;
  snapToStepRef.current = snapToStep;
  rangeRef.current = { min: minPosition, max: maxPosition };
  scaleRef.current = scale;

  const onDragStateChangeRef = useRef(onDragStateChange);
  onDragStateChangeRef.current = onDragStateChange;
  isDraggingRef.current = isDragging;

  const speedEditLabel = SPEED_EDIT_ADJUSTMENTS.find((adjustment) => adjustment.id === speedEditId)?.label;
  const speedEditTargetRef = useRef<SpeedEditTarget | null>(null);
  speedEditTargetRef.current = disabled
    ? null
    : {
        label: speedEditLabel ? t(speedEditLabel) : typeof label === 'string' ? label : null,
        value: numericValue,
        defaultValue: resetValue,
        step,
        minPosition,
        maxPosition,
        format: (val) => `${valueText(val)}${suffix}`,
        toPosition: scale.toPosition,
        toValue: (position) => snapToStep(scale.fromPosition(position)),
        onChange: (val) => onChangeRef.current({ target: { value: val } }),
        onDragStateChange: (state) => {
          onDragStateChangeRef.current(state);
          if (!state) onPointerUp?.();
        },
      };

  const claimSpeedEdit = () => useEditorStore.getState().setEditor({ speedEditTarget: speedEditTargetRef });

  useEffect(() => {
    if (containerRef.current) speedEditTargets.set(containerRef.current, speedEditTargetRef);
    return () => {
      const { speedEditTarget, setEditor } = useEditorStore.getState();
      if (speedEditTarget === speedEditTargetRef) setEditor({ speedEditTarget: null });
    };
  }, []);

  const labelText = typeof label === 'string' ? label : null;
  useEffect(() => {
    const element = labelRef.current;
    if (!element) return;
    truncatedLabels.observe(element);
    return () => truncatedLabels.unobserve(element);
  }, [labelText]);

  useEffect(() => {
    if (!hasReportedDragStateRef.current && !isDragging) return;
    hasReportedDragStateRef.current = true;
    onDragStateChangeRef.current(isDragging);
  }, [isDragging]);

  useEffect(() => {
    return () => {
      if (dragFrameRef.current !== undefined) {
        cancelAnimationFrame(dragFrameRef.current);
      }
      if (isDraggingRef.current) {
        onDragStateChangeRef.current(false);
      }
    };
  }, []);

  const wheelStateRef = useRef({ disabled, value, min, max, step, decimalPlaces });
  wheelStateRef.current = { disabled, value, min, max, step, decimalPlaces };

  useEffect(() => {
    if (!disabled) return;

    pendingTouchRef.current = null;
    suppressTouchChangeRef.current = false;
    isWheelActivelyChangingRef.current = false;

    if (wheelTimeoutRef.current !== undefined) {
      window.clearTimeout(wheelTimeoutRef.current);
      wheelTimeoutRef.current = undefined;
    }
    if (animationFrameRef.current !== undefined) {
      cancelAnimationFrame(animationFrameRef.current);
      animationFrameRef.current = undefined;
    }

    setIsDragging(false);
    setIsEditing(false);
    setIsLabelHovered(false);
    setDisplayValue(value);
    setInputValue(String(value));
  }, [disabled, value]);

  useEffect(() => {
    const sliderElement = containerRef.current;
    if (!sliderElement) return;

    const handleWheel = (event: WheelEvent) => {
      const { disabled, value, min, max, step, decimalPlaces } = wheelStateRef.current;
      if (disabled || !event.shiftKey) {
        return;
      }

      event.preventDefault();
      claimSpeedEdit();
      const direction = -Math.sign(event.deltaY || event.deltaX);
      const newValue = value + direction * step;
      const roundedNewValue = parseFloat(newValue.toFixed(decimalPlaces));

      const clampedValue = Math.max(min, Math.min(max, roundedNewValue));

      if (clampedValue !== value && !isNaN(clampedValue)) {
        isWheelActivelyChangingRef.current = true;
        setDisplayValue(clampedValue);
        setInputValue(String(clampedValue));

        if (wheelTimeoutRef.current !== undefined) {
          window.clearTimeout(wheelTimeoutRef.current);
        }
        wheelTimeoutRef.current = window.setTimeout(() => {
          isWheelActivelyChangingRef.current = false;
        }, 150);

        const syntheticEvent = {
          target: {
            value: clampedValue,
          },
        };
        onChangeRef.current(syntheticEvent);
      }
    };

    sliderElement.addEventListener('wheel', handleWheel, { passive: false });

    return () => {
      sliderElement.removeEventListener('wheel', handleWheel);
    };
  }, []);

  const applyKeyboardStep = (event: KeyboardEvent | React.KeyboardEvent, direction: number) => {
    const { disabled, value, min, max, step } = wheelStateRef.current;
    if (disabled) return;

    event.preventDefault();
    event.stopPropagation();
    claimSpeedEdit();
    const clampedValue = snapToStepRef.current(value + direction * getKeyboardStep(event, step, min, max));
    if (clampedValue === value || isNaN(clampedValue)) return;

    isWheelActivelyChangingRef.current = true;
    setDisplayValue(clampedValue);
    setInputValue(String(clampedValue));
    if (wheelTimeoutRef.current !== undefined) {
      window.clearTimeout(wheelTimeoutRef.current);
    }
    wheelTimeoutRef.current = window.setTimeout(() => {
      isWheelActivelyChangingRef.current = false;
    }, 150);
    onChangeRef.current({ target: { value: clampedValue } });
  };

  const hoverKeyHandlerRef = useRef<(event: KeyboardEvent) => void>(() => {});
  hoverKeyHandlerRef.current = (event) => applyKeyboardStep(event, event.key === 'ArrowUp' ? 1 : -1);
  const hoverKeyHandler = useCallback((event: KeyboardEvent) => hoverKeyHandlerRef.current(event), []);

  useEffect(() => {
    return () => {
      if (hoveredSliderKeyHandler === hoverKeyHandler) hoveredSliderKeyHandler = null;
    };
  }, [hoverKeyHandler]);

  const handlePointerEnter = (e: React.PointerEvent) => {
    if (e.pointerType === 'mouse') hoveredSliderKeyHandler = hoverKeyHandler;
  };

  const handlePointerLeave = () => {
    if (hoveredSliderKeyHandler === hoverKeyHandler) hoveredSliderKeyHandler = null;
  };

  // Handle Dragging
  useEffect(() => {
    if (!isDragging || disabled) return;

    const inputEl = rangeInputRef.current;
    if (!inputEl) return;
    const sliderWidth = inputEl.getBoundingClientRect().width || 1;

    const flushDragValue = () => {
      dragFrameRef.current = undefined;
      const nextValue = pendingDragValueRef.current;
      pendingDragValueRef.current = null;
      if (nextValue === null || nextValue === lastEmittedValueRef.current) return;

      detentHaptic(lastEmittedValueRef.current, nextValue, resetValue, min, max);
      lastEmittedValueRef.current = nextValue;
      setDisplayValue(nextValue);
      setInputValue(String(nextValue));
      onChangeRef.current({ target: { value: nextValue } });
    };

    const handlePointerMove = (e: MouseEvent | TouchEvent) => {
      let clientX: number;
      let shiftKey: boolean;

      if ('touches' in e) {
        if (e.touches.length === 0) return;
        clientX = e.touches[0].clientX;
        shiftKey = hasFineAdjustmentModifier(e);
        if (e.cancelable) e.preventDefault();
      } else {
        clientX = (e as MouseEvent).clientX;
        shiftKey = hasFineAdjustmentModifier(e);
      }

      const deltaX = clientX - lastPointerXRef.current;
      const { min: curMin, max: curMax } = rangeRef.current;

      const multiplier = shiftKey ? FINE_ADJUSTMENT_MULTIPLIER : 1;
      const deltaValue = (deltaX / sliderWidth) * (curMax - curMin) * multiplier;

      const prevAccumulated = accumulatedValueRef.current;
      accumulatedValueRef.current = Math.max(curMin, Math.min(curMax, prevAccumulated + deltaValue));

      const actualDeltaValue = accumulatedValueRef.current - prevAccumulated;
      if (deltaValue !== 0) {
        lastPointerXRef.current += deltaX * (actualDeltaValue / deltaValue);
      } else {
        lastPointerXRef.current = clientX;
      }

      pendingDragValueRef.current = snapToStepRef.current(scaleRef.current.fromPosition(accumulatedValueRef.current));
      if (dragFrameRef.current === undefined) {
        dragFrameRef.current = requestAnimationFrame(flushDragValue);
      }
    };

    const handlePointerUp = () => {
      if (dragFrameRef.current !== undefined) {
        cancelAnimationFrame(dragFrameRef.current);
      }
      flushDragValue();
      lastUpTime.current = Date.now();
      pendingTouchRef.current = null;
      suppressTouchChangeRef.current = false;
      if (isDragging) {
        onPointerUp?.();
      }
      setIsDragging(false);
    };

    window.addEventListener('mousemove', handlePointerMove, { passive: false });
    window.addEventListener('mouseup', handlePointerUp);
    window.addEventListener('touchmove', handlePointerMove, { passive: false });
    window.addEventListener('touchend', handlePointerUp);
    window.addEventListener('touchcancel', handlePointerUp);

    return () => {
      if (dragFrameRef.current !== undefined) {
        cancelAnimationFrame(dragFrameRef.current);
        dragFrameRef.current = undefined;
      }
      pendingDragValueRef.current = null;
      window.removeEventListener('mousemove', handlePointerMove);
      window.removeEventListener('mouseup', handlePointerUp);
      window.removeEventListener('touchmove', handlePointerMove);
      window.removeEventListener('touchend', handlePointerUp);
      window.removeEventListener('touchcancel', handlePointerUp);
    };
  }, [disabled, isDragging]);

  useEffect(() => {
    const leftLive = wasLiveRef.current && !isLive;
    wasLiveRef.current = isLive;
    if (isDragging || isLive) {
      if (animationFrameRef.current) {
        cancelAnimationFrame(animationFrameRef.current);
      }
      return;
    }

    if (isWheelActivelyChangingRef.current || !animateValueChanges || leftLive) {
      if (animationFrameRef.current) {
        cancelAnimationFrame(animationFrameRef.current);
      }
      setDisplayValue(value);
      return;
    }

    const startValue = displayValue;
    const endValue = value;
    const duration = 300;
    let startTime: number | null = null;

    const easeInOut = (t: number) => t * t * (3 - 2 * t);

    const animate = (timestamp: number) => {
      if (!startTime) {
        startTime = timestamp;
      }

      const progress = timestamp - startTime;
      const linearFraction = Math.min(progress / duration, 1);
      const easedFraction = easeInOut(linearFraction);
      const currentValue = startValue + (endValue - startValue) * easedFraction;
      setDisplayValue(currentValue);

      if (linearFraction < 1) {
        animationFrameRef.current = requestAnimationFrame(animate);
      }
    };

    animationFrameRef.current = requestAnimationFrame(animate);

    return () => {
      if (animationFrameRef.current) {
        cancelAnimationFrame(animationFrameRef.current);
      }
    };
  }, [value, isDragging, animateValueChanges, isLive]);

  useEffect(() => {
    if (!isLive && (!isEditing || isDragging)) {
      setInputValue(String(value));
    }
  }, [value, isEditing, isDragging, isLive]);

  useEffect(() => {
    if (isEditing && inputRef.current) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [isEditing]);

  const handleReset = () => {
    if (disabled) return;

    setInputValue(String(resetValue));
    const syntheticEvent = {
      target: {
        value: resetValue,
      },
    };
    onChange(syntheticEvent);
    onPointerUp?.();
  };

  const handleChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    if (disabled || suppressTouchChangeRef.current) {
      return;
    }

    if (!isDragging) {
      const numVal =
        scale === LINEAR_SCALE ? Number(e.target.value) : snapToStep(scale.fromPosition(Number(e.target.value)));
      setDisplayValue(numVal);
      setInputValue(String(numVal));
      onChange(scale === LINEAR_SCALE ? e : { target: { value: numVal } });
    }
  };

  const handleMouseDown = (e: React.MouseEvent<HTMLInputElement>) => {
    if (disabled) return;

    if (Date.now() - lastUpTime.current < DOUBLE_CLICK_THRESHOLD_MS) {
      e.preventDefault();
      return;
    }
    e.preventDefault();
    e.currentTarget.focus({ preventScroll: true });

    const rect = e.currentTarget.getBoundingClientRect();
    const fraction = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    const rawPosition = minPosition + fraction * (maxPosition - minPosition);
    const snappedValue = snapToStep(scale.fromPosition(rawPosition));

    accumulatedValueRef.current = rawPosition;
    lastPointerXRef.current = e.clientX;
    lastEmittedValueRef.current = snappedValue;

    setIsDragging(true);
    setDisplayValue(snappedValue);
    setInputValue(String(snappedValue));
    onChange({ target: { value: snappedValue } });
  };

  const handleTouchStart = (e: React.TouchEvent<HTMLInputElement>) => {
    if (disabled) return;

    if (e.touches.length === 0) return;

    const touch = e.touches[0];
    suppressTouchChangeRef.current = true;

    const inputEl = rangeInputRef.current;
    if (!inputEl) return;

    const rect = inputEl.getBoundingClientRect();
    const thumbX = rect.left + Math.max(0, Math.min(1, getPositionFraction(position))) * rect.width;

    if (Math.abs(touch.clientX - thumbX) > TOUCH_THUMB_HIT_RADIUS_PX) {
      pendingTouchRef.current = null;
      return;
    }

    pendingTouchRef.current = {
      startX: touch.clientX,
      startY: touch.clientY,
      latestX: touch.clientX,
      startPosition: scale.toPosition(position),
    };
  };

  const handleTouchMove = (e: React.TouchEvent<HTMLInputElement>) => {
    if (disabled) return;

    if (isDragging || !pendingTouchRef.current || e.touches.length === 0) return;

    const touch = e.touches[0];
    const pendingTouch = pendingTouchRef.current;
    pendingTouch.latestX = touch.clientX;

    const deltaX = touch.clientX - pendingTouch.startX;
    const deltaY = touch.clientY - pendingTouch.startY;

    if (Math.abs(deltaY) > TOUCH_DRAG_THRESHOLD_PX && Math.abs(deltaY) > Math.abs(deltaX)) {
      pendingTouchRef.current = null;
      return;
    }

    if (Math.abs(deltaX) < TOUCH_DRAG_THRESHOLD_PX || Math.abs(deltaX) < Math.abs(deltaY)) {
      return;
    }

    const inputEl = rangeInputRef.current;
    if (!inputEl) return;

    const rect = inputEl.getBoundingClientRect();
    const multiplier = hasFineAdjustmentModifier(e) ? FINE_ADJUSTMENT_MULTIPLIER : 1;
    const rawPosition = pendingTouch.startPosition + (deltaX / rect.width) * (maxPosition - minPosition) * multiplier;
    const snappedValue = snapToStep(scale.fromPosition(rawPosition));

    accumulatedValueRef.current = rawPosition;
    lastPointerXRef.current = touch.clientX;
    lastEmittedValueRef.current = snappedValue;
    pendingTouchRef.current = null;

    if (e.cancelable) {
      e.preventDefault();
    }

    setIsDragging(true);
    setDisplayValue(snappedValue);
    setInputValue(String(snappedValue));
    onChange({ target: { value: snappedValue } });
  };

  const handleTouchEnd = () => {
    pendingTouchRef.current = null;
    suppressTouchChangeRef.current = false;
  };

  const handleValueClick = () => {
    if (disabled) return;

    const shown = formatValue(numericValue);
    liveEditRef.current = isLive ? parseFloat(shown) : null;
    if (isLive) setInputValue(shown);
    setIsEditing(true);
  };

  const applyTypedValue = (next: number) => {
    if (next === liveEditRef.current) return;
    if (liveEditRef.current !== null) liveEditRef.current = next;
    onChange({ target: { value: next } });
  };

  const handleInputChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    if (disabled) return;

    const textVal = e.target.value;
    if (!/^[0-9.,-]*$/.test(textVal)) {
      return;
    }
    setInputValue(textVal);
    const parseableText = textVal.replace(',', '.');
    const parsedValue = parseFloat(parseableText);
    if (!isNaN(parsedValue)) {
      applyTypedValue(Math.max(min, Math.min(max, parsedValue)));
    }
  };

  const handleInputCommit = () => {
    if (disabled) {
      setInputValue(String(value));
      setIsEditing(false);
      return;
    }

    let newValue = parseFloat(inputValue.replace(',', '.'));
    if (
      liveEditRef.current !== null &&
      (isNaN(newValue) || Math.max(min, Math.min(max, newValue)) === liveEditRef.current)
    ) {
      setIsEditing(false);
      return;
    }
    if (isNaN(newValue)) {
      newValue = value;
    } else {
      newValue = Math.max(min, Math.min(max, newValue));
    }
    const syntheticEvent = {
      target: {
        value: newValue,
      },
    };
    onChange(syntheticEvent);
    setIsEditing(false);
    onPointerUp?.();
  };

  const handleInputKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (disabled) return;

    if (e.key === 'Enter') {
      e.stopPropagation();
      handleInputCommit();
      e.currentTarget.blur();
    } else if (e.key === 'Tab') {
      e.preventDefault();
      handleInputCommit();
      if (containerRef.current) focusAdjacentSliderInput(containerRef.current, e.shiftKey ? -1 : 1);
    } else if (e.key === 'Escape') {
      e.stopPropagation();
      setInputValue(String(value));
      setIsEditing(false);
      e.currentTarget.blur();
    } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault();
      let currentNum = parseFloat(inputValue.replace(',', '.'));
      if (isNaN(currentNum)) {
        currentNum = value;
      }
      const direction = e.key === 'ArrowUp' ? 1 : -1;
      const newValue = currentNum + direction * step;
      const snappedNewValue = snapToStep(newValue);
      setInputValue(String(snappedNewValue));
      applyTypedValue(snappedNewValue);
    }
  };

  const handleRangeKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.ctrlKey || e.metaKey) {
      e.currentTarget.blur();
      return;
    }
    if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      applyKeyboardStep(e, e.key === 'ArrowUp' ? 1 : -1);
      return;
    }
    if (GLOBAL_KEYS.includes(e.key)) {
      e.currentTarget.blur();
    }
  };

  return (
    <div
      className={`mb-2 group${keyframe ? ' relative group/keyframe' : ''} ${disabled ? 'opacity-50 cursor-not-allowed' : ''}`}
      ref={containerRef}
      data-slider
      data-speed-edit-id={speedEditId}
      onPointerDownCapture={disabled ? undefined : claimSpeedEdit}
      onPointerEnter={handlePointerEnter}
      onPointerLeave={handlePointerLeave}
    >
      <div className="flex justify-between items-center gap-2 mb-1">
        <div
          className={`grid min-w-0 ${typeof label === 'string' && !disabled ? 'cursor-pointer' : ''}`}
          onClick={typeof label === 'string' && !disabled ? handleReset : undefined}
          onDoubleClick={typeof label === 'string' && !disabled ? handleReset : undefined}
          onMouseEnter={typeof label === 'string' && !disabled ? () => setIsLabelHovered(true) : undefined}
          onMouseLeave={typeof label === 'string' && !disabled ? () => setIsLabelHovered(false) : undefined}
        >
          <span
            ref={labelRef}
            aria-hidden={isLabelHovered && typeof label === 'string'}
            className={`col-start-1 row-start-1 truncate text-sm font-medium text-text-secondary select-none transition-opacity duration-200 ease-in-out ${
              isLabelHovered && typeof label === 'string' ? 'opacity-0' : 'opacity-100'
            }`}
          >
            {label}
          </span>
          {typeof label === 'string' && (
            <span
              aria-hidden={!isLabelHovered}
              className={`col-start-1 row-start-1 truncate text-sm font-medium text-text-primary select-none transition-opacity duration-200 ease-in-out pointer-events-none ${
                isLabelHovered ? 'opacity-100' : 'opacity-0'
              }`}
            >
              {t('ui.slider.reset')}
            </span>
          )}
        </div>
        <div className={`text-right shrink-0 ${isEditing || keyframe ? 'w-14' : ''}`}>
          {isEditing ? (
            <input
              className="w-full text-sm text-right bg-card-active border border-gray-500 rounded-sm px-1 py-0 outline-none focus:ring-1 focus:ring-blue-500 text-text-primary"
              disabled={disabled}
              max={max}
              min={min}
              onBlur={handleInputCommit}
              onChange={handleInputChange}
              onKeyDown={handleInputKeyDown}
              ref={inputRef}
              step={step}
              type="text"
              value={inputValue}
            />
          ) : (
            <span
              className={`text-sm text-text-primary w-full text-right select-none whitespace-nowrap ${disabled ? '' : 'cursor-text'}`}
              data-slider-value={disabled ? undefined : true}
              onClick={disabled ? undefined : handleValueClick}
              onDoubleClick={disabled ? undefined : handleReset}
              data-tooltip={disabled ? undefined : t('ui.slider.clickToEdit')}
            >
              {valueText(numericValue)}
              {suffix && <span className="text-[10px] align-top inline ml-0.5">{suffix}</span>}
            </span>
          )}
        </div>
      </div>

      <div className="relative w-full h-5">
        <div
          className={`absolute top-1/2 left-0 w-full h-1.5 -translate-y-1/2 rounded-full pointer-events-none ${
            trackClassName || 'bg-card-active'
          }`}
        />
        <div
          className="absolute top-1/2 h-1.5 -translate-y-1/2 rounded-full pointer-events-none bg-accent/25"
          style={{
            left: `${Math.min(fillPercentage, originPercentage)}%`,
            width: `${Math.abs(fillPercentage - originPercentage)}%`,
          }}
        />
        {markers?.map(({ color, value: markerValue }, index) => (
          <div
            className="absolute top-1/2 w-2.5 h-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full pointer-events-none opacity-70"
            key={index}
            style={{
              backgroundColor: color,
              left: `calc(8px + (100% - 16px) * ${Math.max(0, Math.min(1, getPositionFraction(markerValue)))})`,
            }}
          />
        ))}
        <input
          ref={rangeInputRef}
          className={`absolute top-1/2 left-0 w-full h-7 -translate-y-1/2 appearance-none bg-transparent cursor-pointer m-0 p-0 slider-input z-10 ${
            isDragging ? 'slider-thumb-active' : ''
          } ${disabled ? 'cursor-not-allowed' : ''}`}
          style={{ margin: 0, touchAction: isDragging ? 'none' : 'pan-y' }}
          max={String(maxPosition)}
          min={String(minPosition)}
          onChange={handleChange}
          onDoubleClick={handleReset}
          onKeyDown={handleRangeKeyDown}
          onMouseDown={handleMouseDown}
          onTouchStart={handleTouchStart}
          onTouchMove={handleTouchMove}
          onTouchEnd={handleTouchEnd}
          onTouchCancel={handleTouchEnd}
          step={scale === LINEAR_SCALE ? String(step) : 'any'}
          type="range"
          value={scale.toPosition(position)}
        />
      </div>
      {keyframe}
    </div>
  );
};

export default memo(Slider);
