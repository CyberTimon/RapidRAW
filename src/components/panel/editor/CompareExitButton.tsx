import { X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { exitCompare } from '../../../utils/editVersions';

/** Leaves the split and side-by-side views. Marked like the divider so the viewer does not zoom on its click. */
export default function CompareExitButton() {
  const { t } = useTranslation();
  return (
    <button
      data-split-divider
      className="absolute top-3 right-3 z-30 flex items-center gap-1.5 pl-2 pr-3 py-1.5 rounded-full bg-surface/90 backdrop-blur-md text-text-primary text-xs font-medium shadow-lg hover:bg-card-active transition-colors"
      onClick={(e) => {
        e.stopPropagation();
        exitCompare();
      }}
    >
      <X size={14} />
      {t('editor.versions.exitCompare')}
    </button>
  );
}
