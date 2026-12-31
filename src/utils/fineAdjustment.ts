import type React from 'react';

export const FINE_ADJUSTMENT_MULTIPLIER = 0.2;

export const hasFineAdjustmentModifier = (event: MouseEvent | TouchEvent | React.MouseEvent | React.TouchEvent) =>
  'shiftKey' in event && (event.shiftKey || event.altKey);

export interface ArrowStepOptions {
  value: number;
  direction: 1 | -1;
  step: number;
  min: number;
  max: number;
  fine: boolean;
  decimalPlaces: number;
}

const decimalsOf = (n: number): number => {
  const str = Number(n.toFixed(10)).toString();
  return str.includes('.') ? str.split('.')[1].length : 0;
};

/** Arrow keys move a slider by five slider steps, or by a single step with Shift or Alt (5 and 1 on integer sliders). */
export const ARROW_COARSE_STEPS = 5;

export const hasFineAdjustmentKeyModifier = (event: Pick<KeyboardEvent, 'shiftKey' | 'altKey'>): boolean =>
  event.shiftKey || event.altKey;

/**
 * Next value for one arrow-key step on a slider: ARROW_COARSE_STEPS steps, or a single step with the fine modifier.
 * Relative to the current value (like the mouse wheel) and clamped to the slider range.
 */
export const arrowStepValue = ({ value, direction, step, min, max, fine, decimalPlaces }: ArrowStepOptions): number => {
  const increment = direction * step * (fine ? 1 : ARROW_COARSE_STEPS);
  const places = Math.max(decimalPlaces, decimalsOf(increment));
  return parseFloat(Math.max(min, Math.min(max, value + increment)).toFixed(places));
};
