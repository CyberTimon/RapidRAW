import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import HistoryList from '../editor/HistoryList';
import SnapshotsSection from './SnapshotsSection';
import CollapsibleSection from '../../ui/CollapsibleSection';
import PanelHeader from '../../ui/PanelHeader';
import Text from '../../ui/Text';
import { PanelNotice } from '../../video/LookPanelFrame';
import { useEditorStore } from '../../../store/useEditorStore';
import { useVideoKind } from '../../../store/videoIntegration';
import { TextColors } from '../../../types/typography';

export default function HistoryPanel() {
  const { t } = useTranslation();
  const [isHistoryOpen, setIsHistoryOpen] = useState(true);
  const path = useEditorStore((state) => state.selectedImage?.path ?? null);
  const hasHistory = useEditorStore((state) => state.historyLabels.length > 1);
  const isPhoto = useVideoKind() === 'none';

  return (
    <div className="flex flex-col h-full select-none overflow-hidden group/sources">
      <PanelHeader title={t('editor.toolbar.history')} />
      {!path ? (
        <PanelNotice message="editor.ai.noImageSelected" />
      ) : (
        <div className="grow overflow-y-auto p-3 flex flex-col gap-2 custom-scrollbar">
          {isPhoto && <SnapshotsSection path={path} />}
          <CollapsibleSection
            title={t('editor.toolbar.history')}
            isOpen={isHistoryOpen}
            onToggle={() => setIsHistoryOpen((open) => !open)}
            canToggleVisibility={false}
            isContentVisible
          >
            {hasHistory ? (
              <div className="-mx-3 flex flex-col">
                <HistoryList />
              </div>
            ) : (
              <Text color={TextColors.secondary}>{t('editor.history.empty')}</Text>
            )}
          </CollapsibleSection>
        </div>
      )}
    </div>
  );
}
