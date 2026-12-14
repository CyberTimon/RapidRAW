import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import HistoryList from '../editor/HistoryList';
import SnapshotsSection from './SnapshotsSection';
import { SectionBody, SectionHeader } from './NavigatorParts';
import PanelHeader from '../../ui/PanelHeader';
import Text from '../../ui/Text';
import { PanelNotice } from '../../video/LookPanelFrame';
import { useEditorStore } from '../../../store/useEditorStore';
import { useHasHistory, useVideoKind } from '../../../store/videoIntegration';
import { TextColors } from '../../../types/typography';

export default function HistoryPanel() {
  const { t } = useTranslation();
  const [isSnapshotsOpen, setIsSnapshotsOpen] = useState(true);
  const [isHistoryOpen, setIsHistoryOpen] = useState(true);
  const path = useEditorStore((state) => state.selectedImage?.path ?? null);
  const hasHistory = useHasHistory();
  const kind = useVideoKind();
  const isPhoto = kind === 'none';

  const steps = hasHistory ? (
    <div className="-mx-1 flex flex-col">
      <HistoryList />
    </div>
  ) : (
    <Text color={TextColors.secondary} className="px-1">
      {t('editor.history.empty')}
    </Text>
  );

  return (
    <div className="flex flex-col h-full select-none overflow-hidden group/sources">
      <PanelHeader title={t('editor.toolbar.history')} />
      {!path && kind !== 'project' ? (
        <PanelNotice message="editor.ai.noImageSelected" />
      ) : (
        <div className="grow overflow-y-auto p-3 custom-scrollbar">
          {isPhoto && path ? (
            <>
              <SnapshotsSection
                key={path}
                path={path}
                isOpen={isSnapshotsOpen}
                onToggle={() => setIsSnapshotsOpen((open) => !open)}
              />
              <SectionHeader
                title={t('editor.toolbar.history')}
                isOpen={isHistoryOpen}
                onToggle={() => setIsHistoryOpen((open) => !open)}
              />
              <SectionBody isOpen={isHistoryOpen}>{steps}</SectionBody>
            </>
          ) : (
            steps
          )}
        </div>
      )}
    </div>
  );
}
