import i18n from 'i18next';
import { Mask, MaskType, SubMask } from '../types/masks';

export function formatMaskTypeName(type: string) {
  if (type === Mask.AiDepth) return i18n.t('masks.types.depth');
  if (type === Mask.AiSubject) return i18n.t('masks.types.subject');
  if (type === Mask.AiForeground) return i18n.t('masks.types.foreground');
  if (type === Mask.AiSky) return i18n.t('masks.types.sky');
  if (type === Mask.AiText) return i18n.t('masks.types.text');
  if (type === Mask.AiFace) return i18n.t('masks.types.face');
  if (type === Mask.AiSkin) return i18n.t('masks.types.skin');
  if (type === Mask.All) return i18n.t('masks.types.all');
  if (type === Mask.QuickEraser) return i18n.t('masks.types.quickEraser');
  if (type === Mask.Brush) return i18n.t('masks.types.brush');
  if (type === Mask.Flow) return i18n.t('masks.types.flow');
  if (type === Mask.MatchBrush) return i18n.t('masks.types.matchBrush');
  if (type === Mask.Color) return i18n.t('masks.types.color');
  if (type === Mask.Linear) return i18n.t('masks.types.linear');
  if (type === Mask.Luminance) return i18n.t('masks.types.luminance');
  if (type === Mask.Radial) return i18n.t('masks.types.radial');
  if (type === Mask.Rectangle) return i18n.t('masks.types.rectangle');
  if (type === Mask.Pen) return i18n.t('masks.types.pen');
  if (type === Mask.Clone) return i18n.t('masks.types.clone');
  if (type === Mask.Heal) return i18n.t('masks.types.heal');
  if (type === Mask.Liquify) return i18n.t('masks.types.liquify');
  if (type === Mask.Retouch) return i18n.t('masks.types.retouch');
  return type.charAt(0).toUpperCase() + type.slice(1);
}

export function getMaskTypeName(mask: MaskType) {
  if (mask.id === 'others') return i18n.t('masks.types.others');
  if (mask.type === Mask.QuickEraser && mask.name === 'Quick Erase') {
    return i18n.t('masks.types.quickErase');
  }
  return formatMaskTypeName(mask.type);
}

export function getSubMaskName(subMask: Pick<SubMask, 'name' | 'type' | 'parameters'>) {
  const prompt = subMask.type === Mask.AiText ? subMask.parameters?.prompt?.trim() : '';
  return (
    subMask.name?.trim() ||
    (prompt && prompt.charAt(0).toUpperCase() + prompt.slice(1)) ||
    formatMaskTypeName(subMask.type)
  );
}
