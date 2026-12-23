import {
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowRightToLine,
  ArrowUp,
  Blend,
  ChevronsRight,
  Contrast,
  Droplets,
  Expand,
  Moon,
  PanelLeftOpen,
  RotateCcw,
  RotateCw,
  ScanLine,
  Sparkles,
  Sun,
  Type,
  Vibrate,
  WholeWord,
  Zap,
  ZoomIn,
  ZoomOut,
  type LucideIcon,
} from 'lucide-react';
import { BlendMode, Direction, MotionKind, TransitionKind } from '../../types/video';

export type EffectKind = TransitionKind | MotionKind;

type DirectionLabel = Direction | 'in' | 'out' | 'clockwise' | 'counterClockwise' | 'bright' | 'dark';

export interface DirectionOption {
  id: Direction;
  icon: LucideIcon;
  label: DirectionLabel;
}

export const TRANSITION_ICONS: Record<TransitionKind, LucideIcon> = {
  dissolve: Blend,
  dipToBlack: Moon,
  flash: Zap,
  wipe: ArrowRightToLine,
  push: ChevronsRight,
  zoomBlur: Expand,
  spin: RotateCw,
  shake: Vibrate,
  glitch: ScanLine,
  lumaFade: Contrast,
};

export const TRANSITIONS = Object.keys(TRANSITION_ICONS) as Array<TransitionKind>;

export const MOTION_ICONS: Record<MotionKind, LucideIcon> = {
  fade: Blend,
  slide: PanelLeftOpen,
  zoom: ZoomIn,
  pop: Sparkles,
  blur: Droplets,
  wipe: ArrowRightToLine,
  spin: RotateCw,
  typewriter: Type,
  words: WholeWord,
};

export const MOTIONS: Array<MotionKind> = ['fade', 'slide', 'zoom', 'pop', 'blur', 'wipe', 'spin'];

export const TEXT_MOTIONS: Array<MotionKind> = ['typewriter', 'words'];

const ARROWS: Array<DirectionOption> = [
  { id: 'left', icon: ArrowLeft, label: 'left' },
  { id: 'right', icon: ArrowRight, label: 'right' },
  { id: 'up', icon: ArrowUp, label: 'up' },
  { id: 'down', icon: ArrowDown, label: 'down' },
];

const TRANSITION_DIRECTIONS: Partial<Record<TransitionKind, Array<DirectionOption>>> = {
  wipe: ARROWS,
  push: ARROWS,
  zoomBlur: [
    { id: 'up', icon: ZoomIn, label: 'in' },
    { id: 'down', icon: ZoomOut, label: 'out' },
  ],
  spin: [
    { id: 'left', icon: RotateCcw, label: 'counterClockwise' },
    { id: 'right', icon: RotateCw, label: 'clockwise' },
  ],
  lumaFade: [
    { id: 'up', icon: Sun, label: 'bright' },
    { id: 'down', icon: Moon, label: 'dark' },
  ],
};

const MOTION_DIRECTIONS: Partial<Record<MotionKind, Array<DirectionOption>>> = {
  slide: ARROWS,
  wipe: ARROWS,
};

export const transitionDirections = (kind: TransitionKind) => TRANSITION_DIRECTIONS[kind] ?? null;

export const motionDirections = (kind: MotionKind) => MOTION_DIRECTIONS[kind] ?? null;

export const transitionDirection = (kind: TransitionKind, current?: Direction) => {
  const options = transitionDirections(kind);
  return options ? (options.find((option) => option.id === current) ?? options[0]).id : undefined;
};

export const BLEND_MODES: Array<BlendMode> = [
  'normal',
  'multiply',
  'screen',
  'overlay',
  'softLight',
  'add',
  'difference',
  'darken',
  'lighten',
];
