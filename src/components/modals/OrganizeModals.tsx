import { useEffect } from 'react';
import { listen } from '@tauri-apps/api/event';
import { LibraryChangedEvent } from '../../types/organize';
import { useLibraryActions } from '../../hooks/useLibraryActions';
import { loadKeywordTree, useOrganizeStore } from '../../store/useOrganizeStore';
import CatalogImportModal from './CatalogImportModal';
import KeywordSetsModal from './KeywordSetsModal';
import SmartAlbumModal from './SmartAlbumModal';

export default function OrganizeModals() {
  const { handleKeywordsChanged } = useLibraryActions();

  useEffect(() => {
    useOrganizeStore.getState().setOrganize({ changeKeywords: handleKeywordsChanged });
  }, [handleKeywordsChanged]);

  useEffect(() => {
    const unlisten = listen<LibraryChangedEvent>('library-changed', ({ payload }) => {
      if (payload.what === 'keywords' && useOrganizeStore.getState().keywordTreeLoaded) void loadKeywordTree();
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, []);

  return (
    <>
      <KeywordSetsModal />
      <SmartAlbumModal />
      <CatalogImportModal />
    </>
  );
}
