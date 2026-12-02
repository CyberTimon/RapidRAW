import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { useEditorStore } from '../../../store/useEditorStore';
import { useUIStore } from '../../../store/useUIStore';
import { useHistoryList, useVideoKind } from '../../../store/videoIntegration';

export default function HistoryPanel() {
  const { t } = useTranslation();
  const isEditor = useUIStore((state) => state.activeView === 'editor');
  const hasImage = useEditorStore((state) => !!state.selectedImage?.isReady);
  const hasProject = useVideoKind() === 'project';
  const hasTarget = isEditor && (hasImage || hasProject);
  const { labels, index, goTo } = useHistoryList(hasTarget);

  return (
    <section aria-label={t('editor.toolbar.history')} className="flex h-full min-h-0 flex-col p-3">
      <h2 className="mb-2 shrink-0 px-2 text-sm font-semibold text-text-primary">{t('editor.toolbar.history')}</h2>
      {!hasTarget || labels.length <= 1 ? (
        <p className="px-2 py-2 text-sm text-text-secondary">{t('editor.toolbar.historyEmpty')}</p>
      ) : (
        <ol className="custom-scrollbar min-h-0 space-y-1 overflow-y-auto" reversed>
          {labels
            .map((label, step) => ({ label, step }))
            .reverse()
            .map(({ label, step }) => (
              <li key={step}>
                <button
                  type="button"
                  aria-current={step === index ? 'step' : undefined}
                  onClick={() => goTo(step)}
                  className={clsx(
                    'w-full break-words rounded-md border-s-2 px-2.5 py-2 text-start text-sm transition-colors',
                    'focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent',
                    step === index
                      ? 'border-accent bg-card-active font-medium text-text-primary'
                      : 'border-transparent text-text-secondary hover:bg-surface hover:text-text-primary',
                    step > index && 'opacity-70 hover:opacity-100',
                  )}
                >
                  {label || t('editor.toolbar.historyInitial')}
                </button>
              </li>
            ))}
        </ol>
      )}
    </section>
  );
}
