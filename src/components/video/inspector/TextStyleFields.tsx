import { useTranslation } from 'react-i18next';
import { CaseLower, CaseSensitive, CaseUpper, type LucideIcon } from 'lucide-react';
import ColorField from '../../ui/ColorField';
import Slider, { type SliderChangeEvent } from '../../ui/Slider';
import Switch from '../../ui/Switch';
import { TextCase, TitleItem } from '../../../types/video';
import { DEFAULT_BACKDROP_OPACITY, DEFAULT_OUTLINE_COLOR, titleShadow } from '../../../utils/video/titles';
import { IconToggle } from './InspectorControls';

type TextLook = Pick<TitleItem, 'outline' | 'outlineColor' | 'shadow' | 'backdrop' | 'backdropOpacity'>;

const CASES: Array<{ id: TextCase; icon: LucideIcon }> = [
  { id: 'none', icon: CaseSensitive },
  { id: 'upper', icon: CaseUpper },
  { id: 'lower', icon: CaseLower },
];

export function CaseToggles({ value, onChange }: { value: TextCase | undefined; onChange(value: TextCase): void }) {
  const { t } = useTranslation();
  return (
    <>
      {CASES.map(({ id, icon }) => (
        <IconToggle
          key={id}
          icon={icon}
          label={t(`video.inspector.textCase.${id}`)}
          isActive={(value ?? 'none') === id}
          onClick={() => onChange(id)}
        />
      ))}
    </>
  );
}

export function TextLookFields({
  look,
  onChange,
}: {
  look: TextLook;
  onChange(patch: Partial<TextLook>, mergeKey: string | null): void;
}) {
  const { t } = useTranslation();
  const percent = (key: 'outline' | 'shadow' | 'backdropOpacity') => (event: SliderChangeEvent) => {
    const value = Number(event.target.value);
    if (Number.isFinite(value)) onChange({ [key]: value / 100 }, key);
  };
  return (
    <>
      <Slider
        label={t('video.inspector.outline')}
        min={0}
        max={20}
        step={0.5}
        value={(look.outline ?? 0) * 100}
        defaultValue={0}
        suffix="%"
        fillOrigin="min"
        onChange={percent('outline')}
      />
      {(look.outline ?? 0) > 0 && (
        <ColorField
          className="mb-3"
          label={t('video.inspector.outlineColor')}
          value={look.outlineColor ?? DEFAULT_OUTLINE_COLOR}
          onChange={(outlineColor) => onChange({ outlineColor }, 'outlineColor')}
        />
      )}
      <Slider
        label={t('video.inspector.shadow')}
        min={0}
        max={200}
        step={1}
        value={titleShadow(look) * 100}
        defaultValue={look.backdrop ? 0 : 100}
        suffix="%"
        fillOrigin="min"
        onChange={percent('shadow')}
      />
      <Switch
        label={t('video.inspector.backdrop')}
        checked={look.backdrop}
        onChange={(backdrop: boolean) => onChange({ backdrop }, null)}
      />
      {look.backdrop && (
        <div className="pt-3">
          <Slider
            label={t('video.inspector.backdropOpacity')}
            min={10}
            max={100}
            step={1}
            value={Math.round((look.backdropOpacity ?? DEFAULT_BACKDROP_OPACITY) * 100)}
            defaultValue={DEFAULT_BACKDROP_OPACITY * 100}
            suffix="%"
            fillOrigin="min"
            onChange={percent('backdropOpacity')}
          />
        </div>
      )}
    </>
  );
}
