import { type MouseEvent } from 'react';
import { Bookmark, CalendarPlus, CircleDot, CopyCheck, Images, MoveRight, PencilLine, Users, X } from 'lucide-react';
import { useDroppable } from '@dnd-kit/core';
import { useTranslation } from 'react-i18next';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useContextMenu } from '../../../context/ContextMenuContext';
import {
  QUICK_ALBUM_ID,
  SystemView,
  systemViewId,
  useNavigatorStore,
  useTargetAlbumId,
} from '../../../store/useNavigatorStore';
import { SYSTEM_VIEW_LABELS } from '../../../hooks/useLibraryNavigator';
import { setTargetAlbum } from '../../../utils/libraryOps';
import {
  REVIEW_KINDS,
  REVIEW_TITLES,
  REVIEW_VIEW_IDS,
  clearReview,
  findDuplicates,
  groupPaths,
  showReview,
  useReviewStore,
} from '../../../store/useReviewStore';
import { ReviewKind } from '../../../types/organize';
import { NavRow, SectionBody, SectionHeader } from './NavigatorParts';

const VIEW_ICONS: Record<SystemView, React.ElementType> = {
  all: Images,
  recentlyAdded: CalendarPlus,
  quick: Bookmark,
  recentlyEdited: PencilLine,
};

const REVIEW_ICONS: Record<ReviewKind, typeof CopyCheck> = { duplicates: CopyCheck, culling: Users };

const VIEWS: SystemView[] = ['all', 'recentlyAdded', 'quick', 'recentlyEdited'];

export function TargetMarker() {
  const { t } = useTranslation();
  return (
    <span className="shrink-0 text-accent" data-tooltip={t('library.navigator.targetAlbum')}>
      <CircleDot size={12} />
    </span>
  );
}

function QuickAlbumRow({ count, isSelected, isTarget }: { count?: number; isSelected: boolean; isTarget: boolean }) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const { setNodeRef, isOver, active } = useDroppable({
    id: 'library-quick-album',
    data: { type: 'album', id: QUICK_ALBUM_ID, kind: 'quick' },
  });
  const isDropTarget = isOver && active?.data.current?.type === 'library-image';

  return (
    <NavRow
      rowRef={setNodeRef}
      icon={isDropTarget ? MoveRight : Bookmark}
      iconKey={isDropTarget ? 'drop-target' : 'quick'}
      label={t('library.navigator.views.quick')}
      navId={QUICK_ALBUM_ID}
      count={count}
      isSelected={isSelected}
      isDropTarget={isDropTarget}
      trailing={isTarget ? <TargetMarker /> : undefined}
      onClick={() => useNavigatorStore.getState().actions?.openView('quick')}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        showContextMenu(event.clientX, event.clientY, [
          {
            label: t('library.navigator.menu.setTargetAlbum'),
            icon: CircleDot,
            disabled: isTarget,
            onClick: () => setTargetAlbum(QUICK_ALBUM_ID),
          },
        ]);
      }}
    />
  );
}

function ReviewRow({ kind, isSelected }: { kind: ReviewKind; isSelected: boolean }) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const groups = useReviewStore((state) => state.groups[kind]);
  if (!groups) return null;

  return (
    <NavRow
      icon={REVIEW_ICONS[kind]}
      iconKey={kind}
      label={t(REVIEW_TITLES[kind])}
      navId={REVIEW_VIEW_IDS[kind]}
      count={groupPaths(groups).length}
      isSelected={isSelected}
      onClick={() => showReview(kind)}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        showContextMenu(event.clientX, event.clientY, [
          { label: t('library.duplicates.menu.clear'), icon: X, onClick: () => clearReview(kind) },
        ]);
      }}
    />
  );
}

export default function LibrarySection({ isOpen, onToggle }: { isOpen: boolean; onToggle(): void }) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const counts = useNavigatorStore((state) => state.counts);
  const activeAlbumId = useLibraryStore((state) => state.activeAlbumId);
  const target = useTargetAlbumId();

  if (!counts) return null;

  const handleContextMenu = (event: MouseEvent) => {
    event.preventDefault();
    event.stopPropagation();
    showContextMenu(event.clientX, event.clientY, [
      {
        label: t('library.duplicates.menu.find'),
        icon: CopyCheck,
        onClick: () => void findDuplicates(null, t('library.navigator.sections.library')),
      },
    ]);
  };

  return (
    <>
      <div onContextMenu={handleContextMenu}>
        <SectionHeader title={t('library.navigator.sections.library')} isOpen={isOpen} onToggle={onToggle} />
      </div>
      <SectionBody isOpen={isOpen} onContextMenu={handleContextMenu}>
        {VIEWS.map((view) =>
          view === 'quick' ? (
            <QuickAlbumRow
              key={view}
              count={counts.quick}
              isSelected={activeAlbumId === QUICK_ALBUM_ID}
              isTarget={target === QUICK_ALBUM_ID}
            />
          ) : (
            <NavRow
              key={view}
              icon={VIEW_ICONS[view]}
              iconKey={view}
              label={t(SYSTEM_VIEW_LABELS[view])}
              navId={systemViewId(view)}
              count={counts[view]}
              isSelected={activeAlbumId === systemViewId(view)}
              onClick={() => useNavigatorStore.getState().actions?.openView(view)}
            />
          ),
        )}
        {REVIEW_KINDS.map((kind) => (
          <ReviewRow key={kind} kind={kind} isSelected={activeAlbumId === REVIEW_VIEW_IDS[kind]} />
        ))}
      </SectionBody>
    </>
  );
}
