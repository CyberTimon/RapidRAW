import type { TFunction } from 'i18next';
import { ClipboardPaste, Copy, RotateCcw } from 'lucide-react';
import { OPTION_SEPARATOR, Option } from '../types/ui';

export interface SectionMenu {
  copy?(): void;
  paste?(): void;
  canPaste?(): boolean;
  reset?(): void;
}

export const sectionMenuOptions = (t: TFunction, section: string, menu: SectionMenu): Array<Option> => {
  const canPaste = menu.canPaste?.() ?? true;
  const clipboard: Array<Option> = [
    ...(menu.copy
      ? [{ label: t('editor.adjustments.actions.copySectionSettings', { section }), icon: Copy, onClick: menu.copy }]
      : []),
    ...(menu.paste
      ? [
          {
            label: canPaste
              ? t('editor.adjustments.actions.pasteLabel', { section })
              : t('editor.adjustments.actions.pasteSettings'),
            icon: ClipboardPaste,
            onClick: menu.paste,
            disabled: !canPaste,
          },
        ]
      : []),
  ];
  const reset: Array<Option> = menu.reset
    ? [
        {
          label: t('editor.adjustments.actions.resetSectionSettings', { section }),
          icon: RotateCcw,
          onClick: menu.reset,
        },
      ]
    : [];
  return clipboard.length > 0 && reset.length > 0
    ? [...clipboard, { type: OPTION_SEPARATOR }, ...reset]
    : [...clipboard, ...reset];
};
