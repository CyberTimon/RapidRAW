import CatalogImportModal from './CatalogImportModal';
import KeywordSetsModal from './KeywordSetsModal';
import SmartAlbumModal from './SmartAlbumModal';

export default function OrganizeModals() {
  return (
    <>
      <KeywordSetsModal />
      <SmartAlbumModal />
      <CatalogImportModal />
    </>
  );
}
