export enum Mask {
  AiDepth = 'ai-depth',
  AiForeground = 'ai-foreground',
  AiSky = 'ai-sky',
  AiSubject = 'ai-subject',
  AiText = 'ai-text',
  AiFace = 'ai-face',
  AiSkin = 'ai-skin',
  All = 'all',
  Brush = 'brush',
  Flow = 'flow',
  MatchBrush = 'match-brush',
  Color = 'color',
  Linear = 'linear',
  Luminance = 'luminance',
  Pen = 'pen',
  QuickEraser = 'quick-eraser',
  Radial = 'radial',
  Rectangle = 'rectangle',
  Clone = 'clone',
  Heal = 'heal',
  Liquify = 'liquify',
  Retouch = 'retouch',
}

export enum SubMaskMode {
  Additive = 'additive',
  Subtractive = 'subtractive',
  Intersect = 'intersect',
}

export enum ToolType {
  AiSeletor = 'ai-selector',
  Brush = 'brush',
  Eraser = 'eraser',
  GenerativeReplace = 'generative-replace',
  SelectSubject = 'select-subject',
}

export interface MaskType {
  disabled: boolean;
  icon: any;
  id?: string;
  name: string;
  type: Mask;
}

export interface SubMask {
  id: string;
  invert: boolean;
  mode: SubMaskMode;
  name?: string;
  opacity: number;
  parameters?: any;
  type: Mask;
  visible: boolean;
}
