import {
  Folder,
  FolderOpen,
  ChevronUp,
  ChevronDown,
  Album as AlbumIcon,
  Check,
  ListFilter,
  MoveRight,
  ArrowLeft,
  ArrowRight,
  FolderPlus,
  Import,
  RefreshCw,
  Menu,
  Clapperboard,
  Loader2,
  Unplug,
} from 'lucide-react';
import clsx from 'clsx';
import { motion, AnimatePresence, LayoutGroup } from 'framer-motion';
import { memo, useState, useMemo, useEffect, useRef, type MouseEvent as ReactMouseEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { useDraggable, useDroppable, type Active } from '@dnd-kit/core';
import Text from '../../ui/Text';
import PanelHeader from '../../ui/PanelHeader';
import SearchField from '../../ui/SearchField';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useShallow } from 'zustand/react/shallow';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useUIStore } from '../../../store/useUIStore';
import { OPENED_ALBUM_ID, isAlbumInside, useNavigatorStore, useTargetAlbumId } from '../../../store/useNavigatorStore';
import { AlbumItem, SortDirection, type FolderNode } from '../../../types/library';
import { LibraryRootInfo as LibraryRoot } from '../../../types/organize';
import { useOrganizeStore } from '../../../store/useOrganizeStore';
import { FolderTreeSort } from '../../../types/settings';
import { useLibraryActions } from '../../../hooks/useLibraryActions';
import { albumCreateOptions } from '../../../hooks/useAppContextMenus';
import { useShortcut } from '../../../hooks/useShortcuts';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { isPathWithin, parentFolder, rootContaining, samePath } from '../../../utils/libraryOps';
import {
  ALBUM_ICONS,
  CountsVisible,
  RowIcon,
  RowToggle,
  ROW_SPACER,
  SectionAction,
  SectionHeader,
  rowClassName,
} from './NavigatorParts';
import LibrarySection, { TargetMarker } from './LibrarySection';
import KeywordsSection, { filterKeywords } from './KeywordsSection';
import BrowseBySection from './BrowseBySection';
import {
  folderOf,
  newVideoProject,
  openProjectFile,
  openProjectSwitcher,
  prefetchRecentProjects,
  projectDropMedia,
  recentProjectMenu,
  useCurrentProjectPath,
  useRecentProjects,
  useVideoAvailable,
} from '../../../store/videoIntegration';
import ImmichSection from '../../immich/ImmichSection';

interface FolderTreeProps {
  isResizing: boolean;
  onContextMenu(event: any, path: string | null, isPinned?: boolean): void;
  onAlbumContextMenu(event: any, item: AlbumItem | null): void;
  onFolderSelect(folder: string, skipHistory?: boolean): void;
  onSelectAlbum(albumId: string, albumName: string, images: string[], skipHistory?: boolean): void;
  onToggleFolder(folder: string): void;
  onOpenFolder(): void;
  onNavBack(): void;
  onNavForward(): void;
  style: any;
  isInstantTransition: boolean;
}

interface TreeNodeProps {
  sectionId: string;
  expandedFolders: Set<string>;
  isExpanded: boolean;
  node: FolderNode;
  root?: LibraryRoot | null;
  isTopLevel?: boolean;
  onContextMenu(event: any, path: string, isPinned?: boolean): void;
  onFolderSelect(folder: string): void;
  onToggle(path: string): void;
  selectedPath: string | null;
  pinnedFolders: string[];
  showImageCounts: boolean;
  isInstantTransition: boolean;
  folderIcons: Record<string, string>;
  isLayoutDragging: boolean;
}

interface VisibleProps {
  index: number;
  total: number;
}

const NO_PINNED_FOLDERS: string[] = [];
const NO_FOLDER_ICONS: Record<string, string> = {};
const NO_ROOTS: LibraryRoot[] = [];
const DEFAULT_OPEN_SECTIONS = ['current'];
const LIBRARY_COLLAPSED = 'libraryCollapsed';
const ALBUMS_ROOT_DROP = {
  id: 'albums-root',
  data: { type: 'albums-root' as const },
  accepts: (active: Active | null) => active?.data.current?.type === 'navigator-album',
};
const PROJECTS_SECTION = 'recentProjects';
const PROJECTS_SHOWN = 8;
const DEFAULT_FOLDER_TREE_SORT: FolderTreeSort = { key: 'name', order: SortDirection.Ascending };

const filterTree = (node: FolderNode | null, query: string): FolderNode | null => {
  if (!node) {
    return null;
  }

  const lowerCaseQuery = query.toLowerCase();
  const isMatch = node.name.toLowerCase().includes(lowerCaseQuery);

  if (!node.children || node.children.length === 0) {
    return isMatch ? node : null;
  }

  const filteredChildren = node.children
    .map((child: FolderNode) => filterTree(child, query))
    .filter((child: FolderNode | null): child is FolderNode => child !== null);

  if (isMatch || filteredChildren.length > 0) {
    return { ...node, children: filteredChildren };
  }

  return null;
};

const getAutoExpandedPaths = (node: FolderNode, paths: Set<string>) => {
  if (node.children && node.children.length > 0) {
    paths.add(node.path);
    node.children.forEach((child: FolderNode) => getAutoExpandedPaths(child, paths));
  }
};

const filterAlbumTree = (node: AlbumItem | null, query: string): AlbumItem | null => {
  if (!node) return null;

  const lowerCaseQuery = query.toLowerCase();
  const isMatch = node.name.toLowerCase().includes(lowerCaseQuery);

  if (node.type === 'album') {
    return isMatch ? node : null;
  }

  if (node.type === 'group') {
    const filteredChildren = node.children
      .map((child: AlbumItem) => filterAlbumTree(child, query))
      .filter((child): child is AlbumItem => child !== null);

    if (isMatch || filteredChildren.length > 0) {
      return { ...node, children: filteredChildren };
    }
  }

  return null;
};

const getAutoExpandedAlbumGroups = (node: AlbumItem, groups: Set<string>) => {
  if (node.type === 'group' && node.children.length > 0) {
    groups.add(node.id);
    node.children.forEach((child) => getAutoExpandedAlbumGroups(child, groups));
  }
};

const sortFolderTree = (nodes: FolderNode[], sort: FolderTreeSort): FolderNode[] => {
  if (!nodes) return [];
  const sorted = [...nodes].sort((a, b) => {
    let comparison = 0;
    if (sort.key === 'name') comparison = a.name.localeCompare(b.name);
    else if (sort.key === 'modified') comparison = (a.modified || 0) - (b.modified || 0);
    else if (sort.key === 'created') comparison = (a.created || 0) - (b.created || 0);
    else if (sort.key === 'imageCount') comparison = (a.imageCount || 0) - (b.imageCount || 0);
    return sort.order === SortDirection.Ascending ? comparison : -comparison;
  });
  return sorted.map((node) => ({
    ...node,
    children: node.children && node.children.length > 0 ? sortFolderTree(node.children, sort) : node.children,
  }));
};

function FolderOptionsMenu({
  sort,
  onChange,
  onAddFolder,
  onRefresh,
}: {
  sort: FolderTreeSort;
  onChange: (s: FolderTreeSort) => void;
  onAddFolder: () => void;
  onRefresh: () => void;
}) {
  const [isOpen, setIsOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  const { t } = useTranslation();

  useEffect(() => {
    const handleClickOutside = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setIsOpen(false);
    };
    if (isOpen) {
      document.addEventListener('mousedown', handleClickOutside);
    }
    return () => document.removeEventListener('mousedown', handleClickOutside);
  }, [isOpen]);

  const options = [
    { key: 'name', label: t('library.folders.sort.name') },
    { key: 'created', label: t('library.folders.sort.created') },
    { key: 'modified', label: t('library.folders.sort.modified') },
    { key: 'imageCount', label: t('library.folders.sort.imageCount') },
  ];

  return (
    <div className="relative" ref={menuRef}>
      <button
        className={clsx(
          'flex items-center justify-center shrink-0 w-9 h-9 bg-surface rounded-md hover:bg-card-active transition-colors text-text-secondary hover:text-text-primary',
          isOpen && 'bg-card-active',
        )}
        onClick={() => setIsOpen(!isOpen)}
        data-tooltip={t('library.folders.tooltips.moreOptions')}
      >
        <Menu size={16} />
      </button>
      <AnimatePresence>
        {isOpen && (
          <motion.div
            initial={{ opacity: 0, scale: 0.95 }}
            animate={{ opacity: 1, scale: 1 }}
            exit={{ opacity: 0, scale: 0.95 }}
            transition={{ duration: 0.1, ease: 'easeOut' }}
            className="absolute right-0 top-full mt-2 z-50 origin-top-right"
          >
            <div
              className="bg-surface/95 backdrop-blur-md rounded-lg shadow-xl p-2 w-64 border border-border-color/50 flex flex-col"
              role="menu"
            >
              <div className="px-3 py-2 relative flex items-center justify-between">
                <Text
                  as="div"
                  variant={TextVariants.small}
                  weight={TextWeights.semibold}
                  className="uppercase text-text-secondary"
                >
                  {t('library.header.viewOptions.sortBy')}
                </Text>
                <button
                  onClick={(e) => {
                    e.stopPropagation();
                    onChange({
                      ...sort,
                      order:
                        sort.order === SortDirection.Ascending ? SortDirection.Descending : SortDirection.Ascending,
                    });
                  }}
                  data-tooltip={
                    sort.order === SortDirection.Ascending
                      ? t('library.header.viewOptions.sortDescending')
                      : t('library.header.viewOptions.sortAscending')
                  }
                  className="p-1 bg-transparent border-none text-text-secondary hover:text-text-primary transition-colors"
                >
                  {sort.order === SortDirection.Ascending ? <ChevronUp size={16} /> : <ChevronDown size={16} />}
                </button>
              </div>

              {options.map((opt) => {
                const isSelected = sort.key === opt.key;
                return (
                  <button
                    key={opt.key}
                    className="w-full text-left px-3 py-2 text-sm rounded-md flex items-center gap-3 justify-between transition-colors duration-150 text-text-primary hover:bg-menu-hover"
                    onClick={() => {
                      if (sort.key !== opt.key) {
                        onChange({ key: opt.key as any, order: sort.order });
                      }
                      setIsOpen(false);
                    }}
                    role="menuitem"
                  >
                    <div className="flex items-center gap-3 capitalize">
                      <span>{opt.label}</span>
                    </div>
                    {isSelected && <Check size={16} className="text-text-primary" />}
                  </button>
                );
              })}
              <div className="h-px bg-text-secondary/20 my-1 mx-2" />
              <button
                className="w-full text-left px-3 py-2 text-sm rounded-md flex items-center gap-3 justify-between transition-colors duration-150 text-text-primary hover:bg-menu-hover"
                onClick={() => {
                  onAddFolder();
                  setIsOpen(false);
                }}
                role="menuitem"
              >
                <div className="flex items-center gap-3 capitalize">
                  <FolderPlus size={16} />
                  <span>{t('library.folders.addFolder')}</span>
                </div>
              </button>

              <button
                className="w-full text-left px-3 py-2 text-sm rounded-md flex items-center gap-3 justify-between transition-colors duration-150 text-text-primary hover:bg-menu-hover"
                onClick={() => {
                  onRefresh();
                  setIsOpen(false);
                }}
                role="menuitem"
              >
                <div className="flex items-center gap-3 capitalize">
                  <RefreshCw size={16} />
                  <span>{t('contextMenus.folders.refresh')}</span>
                </div>
              </button>
              <div className="h-px bg-text-secondary/20 my-1 mx-2" />
              <button
                className="w-full text-left px-3 py-2 text-sm rounded-md flex items-center gap-3 justify-between transition-colors duration-150 text-text-primary hover:bg-menu-hover"
                onClick={() => {
                  useOrganizeStore.getState().setOrganize({ catalogImport: { app: 'lightroom', path: '' } });
                  setIsOpen(false);
                }}
                role="menuitem"
              >
                <div className="flex items-center gap-3">
                  <Import size={16} />
                  <span>{t('library.importCatalog.menu.anotherApp')}</span>
                </div>
              </button>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

const getAlbumImageCount = (item: AlbumItem): number => {
  if (typeof item.count === 'number') return item.count;
  if (item.type === 'album') return item.images.length;
  return item.children.reduce((sum, child) => sum + getAlbumImageCount(child), 0);
};

const acceptsAlbumDrop = (active: Active | null, item: AlbumItem) => {
  const data = active?.data.current;
  if (data?.type === 'library-image')
    return item.type === 'album' && item.kind !== 'smart' && item.id !== OPENED_ALBUM_ID;
  if (data?.type !== 'navigator-album' || item.type !== 'group') return false;
  const { selectedAlbumIds } = useNavigatorStore.getState();
  const dragged: string[] = selectedAlbumIds.includes(data.id) ? selectedAlbumIds : [data.id];
  const { albumTree } = useLibraryStore.getState();
  return dragged.every((id) => id !== item.id && !isAlbumInside(albumTree, item.id, id));
};

const albumIconOf = (item: AlbumItem, isExpanded: boolean): React.ElementType => {
  if (item.icon && ALBUM_ICONS[item.icon]) return ALBUM_ICONS[item.icon];
  if (item.type === 'group') return isExpanded ? FolderOpen : Folder;
  return item.kind === 'smart' ? ListFilter : AlbumIcon;
};

function AlbumTreeNode({
  sectionId,
  item,
  expandedGroups,
  onToggle,
  onSelectAlbum,
  onContextMenu,
  selectedAlbumId,
  showImageCounts,
  isLayoutDragging,
  targetAlbumId,
}: {
  sectionId: string;
  item: AlbumItem;
  expandedGroups: Set<string>;
  onToggle: (id: string) => void;
  onSelectAlbum: (id: string, name: string, images: string[]) => void;
  onContextMenu: (e: any, item: AlbumItem) => void;
  selectedAlbumId: string | null;
  showImageCounts: boolean;
  isLayoutDragging: boolean;
  targetAlbumId: string;
}) {
  const isGroup = item.type === 'group';
  const isExpanded = expandedGroups.has(item.id);
  const isMultiSelected = useNavigatorStore((state) => state.selectedAlbumIds.includes(item.id));
  const isSelected = item.id === selectedAlbumId || isMultiSelected;
  const imageCount = getAlbumImageCount(item);

  const drop = useDroppable({
    id: `album-${sectionId}-${item.id}`,
    data: { type: 'album', id: item.id, kind: isGroup ? 'group' : (item.kind ?? 'manual') },
    disabled: isLayoutDragging,
  });
  const drag = useDraggable({
    id: `album-drag-${sectionId}-${item.id}`,
    data: { type: 'navigator-album', id: item.id, label: item.name, icon: albumIconOf(item, false) },
    disabled: isLayoutDragging,
  });

  const isDropTarget = drop.isOver && acceptsAlbumDrop(drop.active, item);
  const ItemIcon = isDropTarget ? MoveRight : albumIconOf(item, isExpanded);
  const iconKey = isDropTarget
    ? 'drop-target'
    : item.icon || (isGroup ? (isExpanded ? 'group-open' : 'group-closed') : (item.kind ?? 'album'));

  const handleClick = (event: ReactMouseEvent) => {
    if (event.ctrlKey || event.metaKey) {
      useNavigatorStore.setState((state) => ({
        selectedAlbumIds: state.selectedAlbumIds.includes(item.id)
          ? state.selectedAlbumIds.filter((id) => id !== item.id)
          : [...state.selectedAlbumIds, item.id],
      }));
      return;
    }
    useNavigatorStore.setState({ selectedAlbumIds: [] });
    if (item.type === 'group') onToggle(item.id);
    else onSelectAlbum(item.id, item.name, item.images);
  };

  return (
    <Text as="div" color={TextColors.primary} weight={TextWeights.medium}>
      <div
        ref={(element) => {
          drop.setNodeRef(element);
          drag.setNodeRef(element);
        }}
        className={rowClassName(isSelected, isDropTarget)}
        data-nav-id={item.id}
        onClick={handleClick}
        onContextMenu={(e) => onContextMenu(e, item)}
        data-tooltip={item.type === 'album' && item.kind === 'smart' ? item.rule : undefined}
        {...drag.attributes}
        {...drag.listeners}
      >
        <div className="relative w-5 h-5 flex items-center justify-center p-0.5 rounded-sm text-text-secondary shrink-0">
          <RowIcon icon={ItemIcon} iconKey={iconKey} />
        </div>

        <span onDoubleClick={() => isGroup && onToggle(item.id)} className="min-w-0 flex-1 select-none">
          <span className="block truncate">{item.name}</span>
        </span>

        {item.id === targetAlbumId && <TargetMarker />}

        {imageCount > 0 && (
          <Text
            as="span"
            variant={TextVariants.small}
            color={TextColors.secondary}
            className={clsx(
              'ml-auto min-w-8 shrink-0 text-right tabular-nums transition-opacity ease-in-out duration-300',
              showImageCounts ? 'opacity-100' : 'opacity-0',
            )}
          >
            {imageCount}
          </Text>
        )}

        {isGroup ? <RowToggle isOpen={isExpanded} onToggle={() => onToggle(item.id)} /> : ROW_SPACER}
      </div>

      <AnimatePresence>
        {item.type === 'group' && isExpanded && item.children.length > 0 && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            className="pl-1 border-l-[1.5px] border-border-color/50 ml-3.75 overflow-hidden"
          >
            <div className="py-1">
              <AnimatePresence>
                {item.children.map((child) => (
                  <motion.div
                    key={`${sectionId}-${child.id}`}
                    initial={{ opacity: 0, height: 0, x: -10 }}
                    animate={{ opacity: 1, height: 'auto', x: 0 }}
                    exit={{ opacity: 0, height: 0, x: -10, overflow: 'hidden' }}
                    transition={{ duration: 0.2 }}
                  >
                    <AlbumTreeNode
                      sectionId={sectionId}
                      item={child}
                      expandedGroups={expandedGroups}
                      onToggle={onToggle}
                      onSelectAlbum={onSelectAlbum}
                      onContextMenu={onContextMenu}
                      selectedAlbumId={selectedAlbumId}
                      showImageCounts={showImageCounts}
                      isLayoutDragging={isLayoutDragging}
                      targetAlbumId={targetAlbumId}
                    />
                  </motion.div>
                ))}
              </AnimatePresence>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </Text>
  );
}

function ProjectRow({
  path,
  name,
  isActive,
  isLayoutDragging,
}: {
  path: string;
  name: string;
  isActive: boolean;
  isLayoutDragging: boolean;
}) {
  const { showContextMenu } = useContextMenu();
  const { setNodeRef, isOver, active } = useDroppable({
    id: `project-${path}`,
    data: { type: 'video-project', path },
    disabled: isLayoutDragging,
  });
  const isDropTarget = isOver && projectDropMedia(active).length > 0;

  return (
    <Text as="div" color={TextColors.primary} weight={TextWeights.medium}>
      <div
        ref={setNodeRef}
        className={rowClassName(isActive, isDropTarget)}
        onClick={() => void openProjectFile(path)}
        onContextMenu={(e) => {
          e.preventDefault();
          e.stopPropagation();
          showContextMenu(e.clientX, e.clientY, recentProjectMenu(path));
        }}
        data-tooltip={folderOf(path)}
      >
        <div className="relative w-5 h-5 flex items-center justify-center p-0.5 rounded-sm text-text-secondary shrink-0">
          <RowIcon icon={isDropTarget ? MoveRight : Clapperboard} iconKey={isDropTarget ? 'drop-target' : 'project'} />
        </div>
        <span className="min-w-0 flex-1 select-none">
          <span className="block truncate">{name}</span>
        </span>
        <div className="w-5 h-5 shrink-0" aria-hidden="true" />
      </div>
    </Text>
  );
}

function MoreProjectsRow() {
  const { t } = useTranslation();
  const shortcut = useShortcut('open_recent_project');
  return (
    <Text as="div" color={TextColors.secondary} weight={TextWeights.medium}>
      <div
        className={rowClassName(false, false)}
        onClick={openProjectSwitcher}
        data-tooltip={t('video.project.openRecent')}
        {...shortcut}
      >
        <div className="w-5 h-5 shrink-0" aria-hidden="true" />
        <span className="min-w-0 flex-1 select-none">
          <span className="block truncate">{t('video.project.more')}</span>
        </span>
      </div>
    </Text>
  );
}

const acceptsFolderDrop = (active: Active | null, path: string) => {
  const data = active?.data.current;
  if (data?.type === 'library-image') return true;
  if (data?.type !== 'navigator-folder') return false;
  return !isPathWithin(path, data.path) && !samePath(parentFolder(data.path), path);
};

function FolderState({ root }: { root: LibraryRoot | null }) {
  const { t } = useTranslation();
  if (root?.state === 'offline') {
    return (
      <span className="shrink-0 flex text-text-secondary" data-tooltip={t('library.navigator.views.offline')}>
        <Unplug size={14} />
      </span>
    );
  }
  if (!root?.scanning) return null;
  return (
    <span className="shrink-0 flex text-text-secondary" data-tooltip={t('library.navigator.folderState.scanning')}>
      <Loader2 size={14} className="animate-spin" />
    </span>
  );
}

const TreeNode = memo(function TreeNode({
  sectionId,
  expandedFolders,
  isExpanded,
  node,
  root = null,
  isTopLevel = false,
  onContextMenu,
  onFolderSelect,
  onToggle,
  selectedPath,
  pinnedFolders,
  showImageCounts,
  isInstantTransition,
  folderIcons,
  isLayoutDragging,
}: TreeNodeProps) {
  const hasChildren = node.hasSubdirs || (node.children && node.children.length > 0);
  const isOpen = isExpanded && hasChildren;
  const isSelected = node.path === selectedPath;
  const isPinned = pinnedFolders.includes(node.path);
  const isUnavailable = !!root && root.state !== 'online';
  const isFileDropTarget = useNavigatorStore((state) => state.fileDropFolder === node.path);

  const drop = useDroppable({
    id: `folder-${sectionId}-${node.path}`,
    data: { type: 'folder', path: node.path },
    disabled: isLayoutDragging || isUnavailable,
  });
  const drag = useDraggable({
    id: `folder-drag-${sectionId}-${node.path}`,
    data: { type: 'navigator-folder', path: node.path, label: node.name, icon: Folder },
    disabled: isLayoutDragging || isTopLevel || isUnavailable,
  });

  const isDropTarget = (drop.isOver && acceptsFolderDrop(drop.active, node.path)) || isFileDropTarget;

  const handleFolderIconClick = (e: any) => {
    e.stopPropagation();
    if (hasChildren) {
      onToggle(node.path);
    }
  };

  const handleNameClick = () => {
    onFolderSelect(node.path);
  };

  const handleNameDoubleClick = () => {
    if (hasChildren) {
      onToggle(node.path);
    }
  };

  const containerVariants: any = {
    closed: { height: 0, opacity: 0, transition: { duration: 0.2, ease: 'easeInOut' } },
    open: { height: 'auto', opacity: 1, transition: { duration: 0.25, ease: 'easeInOut' } },
  };

  const itemVariants = {
    hidden: { opacity: 0, x: -15 },
    visible: ({ index, total }: VisibleProps) => ({
      opacity: 1,
      x: 0,
      transition: {
        duration: 0.25,
        delay: total < 8 ? index * 0.05 : 0,
      },
    }),
    exit: { opacity: 0, x: -15, transition: { duration: 0.2 } },
  };

  const currentFolderIconKey = folderIcons[node.path];
  let ResolvedIcon: React.ElementType = isOpen ? FolderOpen : Folder;

  if (currentFolderIconKey && ALBUM_ICONS[currentFolderIconKey]) {
    ResolvedIcon = ALBUM_ICONS[currentFolderIconKey];
  }

  if (isDropTarget) {
    ResolvedIcon = MoveRight;
  }

  const iconKey = isDropTarget ? 'drop-target' : currentFolderIconKey || (isOpen ? 'folder-open' : 'folder-closed');

  return (
    <Text as="div" color={TextColors.primary} weight={TextWeights.medium}>
      <div
        ref={(element) => {
          drop.setNodeRef(element);
          drag.setNodeRef(element);
        }}
        className={rowClassName(isSelected, isDropTarget)}
        data-nav-id={node.path}
        onClick={handleNameClick}
        onContextMenu={(e: any) => onContextMenu(e, node.path, isPinned)}
        {...drag.attributes}
        {...drag.listeners}
      >
        <div
          className={clsx(
            'relative w-5 h-5 flex items-center justify-center p-0.5 rounded-sm text-text-secondary transition-colors shrink-0',
            {
              'hover:bg-surface-hover': !isSelected && hasChildren && !isDropTarget,
            },
          )}
          onClick={handleFolderIconClick}
        >
          <RowIcon icon={ResolvedIcon} iconKey={iconKey} />
        </div>

        <span
          onDoubleClick={handleNameDoubleClick}
          className={clsx('min-w-0 flex-1 select-none', isUnavailable && 'text-text-secondary')}
        >
          <span className="block truncate">{node.name}</span>
        </span>

        {root && samePath(root.path, node.path) && <FolderState root={root} />}

        {typeof node.imageCount === 'number' && node.imageCount > 0 && (
          <Text
            as="span"
            variant={TextVariants.small}
            color={TextColors.secondary}
            className={clsx(
              'ml-auto min-w-8 shrink-0 text-right tabular-nums transition-opacity ease-in-out duration-300',
              showImageCounts ? 'opacity-100' : 'opacity-0',
            )}
          >
            {node.imageCount}
          </Text>
        )}

        {hasChildren && (
          <Text
            as="div"
            color={TextColors.secondary}
            className="p-0.5 rounded-sm hover:bg-surface/50"
            onClick={handleFolderIconClick}
          >
            {isOpen ? <ChevronUp size={16} className="shrink-0" /> : <ChevronDown size={16} className="shrink-0" />}
          </Text>
        )}
        {!hasChildren && <div className="w-5 h-5 shrink-0" aria-hidden="true" />}
      </div>

      <AnimatePresence initial={false}>
        {isOpen && node.children && node.children.length > 0 && (
          <motion.div
            animate="open"
            className="pl-1 border-l-[1.5px] border-border-color/50 ml-3.75 overflow-hidden"
            exit="closed"
            initial={isInstantTransition ? 'open' : 'closed'}
            key="children-container"
            variants={containerVariants}
          >
            <div className="py-1">
              <AnimatePresence>
                {node?.children?.map((childNode: any, index: number) => (
                  <motion.div
                    animate="visible"
                    custom={{ index, total: node.children.length }}
                    exit="exit"
                    initial={isInstantTransition ? 'visible' : 'hidden'}
                    key={`${sectionId}-${childNode.path}`}
                    layout={isInstantTransition ? false : 'position'}
                    variants={itemVariants}
                  >
                    <TreeNode
                      sectionId={sectionId}
                      expandedFolders={expandedFolders}
                      isExpanded={expandedFolders.has(childNode.path)}
                      node={childNode}
                      root={root}
                      onContextMenu={onContextMenu}
                      onFolderSelect={onFolderSelect}
                      onToggle={onToggle}
                      selectedPath={selectedPath}
                      pinnedFolders={pinnedFolders}
                      showImageCounts={showImageCounts}
                      isInstantTransition={isInstantTransition}
                      folderIcons={folderIcons}
                      isLayoutDragging={isLayoutDragging}
                    />
                  </motion.div>
                ))}
              </AnimatePresence>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </Text>
  );
});

function FolderTree({
  isResizing,
  onContextMenu,
  onAlbumContextMenu,
  onFolderSelect,
  onSelectAlbum,
  onToggleFolder,
  onOpenFolder,
  onNavBack,
  onNavForward,
  style,
  isInstantTransition,
}: FolderTreeProps) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const { appSettings, handleSettingsChange } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      handleSettingsChange: state.handleSettingsChange,
    })),
  );

  const isLayoutDragging = useUIStore((state) => !!state.activeLayoutDragItem);
  const isVideoAvailable = useVideoAvailable();
  const recentProjects = useRecentProjects();
  const openProjectPath = useCurrentProjectPath();

  const {
    folderTrees,
    pinnedFolderTrees,
    currentFolderPath: selectedPath,
    expandedFolders,
    isTreeLoading: isLoading,
    albumTree,
    activeAlbumId,
    expandedAlbumGroups,
    navHistory,
    navIndex,
  } = useLibraryStore(
    useShallow((state) => ({
      folderTrees: state.folderTrees,
      pinnedFolderTrees: state.pinnedFolderTrees,
      currentFolderPath: state.currentFolderPath,
      expandedFolders: state.expandedFolders,
      isTreeLoading: state.isTreeLoading,
      albumTree: state.albumTree,
      activeAlbumId: state.activeAlbumId,
      expandedAlbumGroups: state.expandedAlbumGroups,
      navHistory: state.navHistory,
      navIndex: state.navIndex,
    })),
  );

  const [searchQuery, setSearchQuery] = useState('');
  const [isHovering, setIsHovering] = useState(false);
  const trimmedQuery = searchQuery.trim();
  const isSearching = trimmedQuery.length > 1;
  const scrollRef = useRef<HTMLDivElement>(null);
  const hasRevealedRef = useRef(false);
  const currentNavId = activeAlbumId ?? selectedPath;
  const pinnedFolders = appSettings?.pinnedFolders || NO_PINNED_FOLDERS;
  const openSections = appSettings?.openTreeSections ?? DEFAULT_OPEN_SECTIONS;
  const showImageCounts = appSettings?.enableFolderImageCounts ?? false;
  const folderIcons = appSettings?.folderIcons || NO_FOLDER_ICONS;
  const folderTreeSort: FolderTreeSort = appSettings?.folderTreeSort || DEFAULT_FOLDER_TREE_SORT;

  const { refreshAllFolderTrees } = useLibraryActions();
  const roots = useNavigatorStore((state) => state.roots) ?? NO_ROOTS;
  const targetAlbumId = useTargetAlbumId();

  useEffect(() => {
    if (isVideoAvailable) prefetchRecentProjects();
  }, [isVideoAvailable]);

  useEffect(() => {
    const container = scrollRef.current;
    if (!container || !currentNavId || isSearching) return;
    const selector = `[data-nav-id="${CSS.escape(currentNavId)}"]`;

    const reveal = () => {
      const view = container.getBoundingClientRect();
      const rects = [...container.querySelectorAll(selector)].map((row) => row.getBoundingClientRect());
      if (rects.length === 0) return false;
      if (rects.some((rect) => rect.top >= view.top && rect.bottom <= view.bottom)) {
        hasRevealedRef.current = true;
        return true;
      }

      const rect = rects[0];
      const top = container.scrollTop + rect.top - view.top;
      if (top + rect.height > container.scrollHeight) return false;

      const isPartlyVisible = rect.bottom > view.top && rect.top < view.bottom;
      const target = !isPartlyVisible
        ? top - (container.clientHeight - rect.height) / 2
        : rect.top < view.top
          ? top
          : top + rect.height - container.clientHeight;
      container.scrollTo({ top: target, behavior: hasRevealedRef.current ? 'smooth' : 'instant' });
      hasRevealedRef.current = true;
      return true;
    };

    if (reveal()) return;

    const observer = new ResizeObserver(() => {
      if (reveal()) stop();
    });
    const stop = () => {
      observer.disconnect();
      container.removeEventListener('wheel', stop);
      container.removeEventListener('pointerdown', stop);
    };
    [...container.children].forEach((child) => observer.observe(child));
    container.addEventListener('wheel', stop, { passive: true });
    container.addEventListener('pointerdown', stop);
    return stop;
  }, [currentNavId, isSearching]);

  const toggleSection = (section: string) => {
    if (appSettings) {
      const isOpen = openSections.includes(section);
      const newSections = isOpen ? openSections.filter((s) => s !== section) : [...openSections, section];

      handleSettingsChange({ ...appSettings, openTreeSections: newSections });
    }
  };

  const handleEmptyAreaContextMenu = (e: any) => {
    if (e.target === e.currentTarget) {
      onContextMenu(e, null, false);
    }
  };

  const toggleAlbumGroup = (id: string) => {
    useLibraryStore.getState().setLibrary((state) => {
      const next = new Set(state.expandedAlbumGroups);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return { expandedAlbumGroups: next };
    });
  };

  const hasVisibleKeywords = useOrganizeStore(
    (state) =>
      isSearching &&
      state.keywordTreeLoaded &&
      filterKeywords(state.keywordTree, trimmedQuery.toLowerCase()).length > 0,
  );

  const libraryTrees = useMemo(() => {
    const unlisted = roots.filter((root) => !folderTrees.some((tree: FolderNode) => samePath(tree.path, root.path)));
    return [
      ...folderTrees,
      ...unlisted.map((root): FolderNode => ({
        name: root.name,
        path: root.path,
        children: [],
        isDir: true,
        imageCount: showImageCounts ? root.photoCount : 0,
        hasSubdirs: false,
      })),
    ];
  }, [folderTrees, roots, showImageCounts]);

  const rootOf = (path: string) => roots.find((root) => samePath(root.path, path)) ?? null;

  const filteredTrees = useMemo(() => {
    let base = libraryTrees;
    if (isSearching) {
      base = base.map((tree: any) => filterTree(tree, trimmedQuery)).filter((t: any) => t !== null);
    }
    return sortFolderTree(base, folderTreeSort);
  }, [libraryTrees, trimmedQuery, isSearching, folderTreeSort]);

  const filteredPinnedTrees = useMemo(() => {
    let base = pinnedFolderTrees;
    if (isSearching) {
      base = base.map((pinnedTree) => filterTree(pinnedTree, trimmedQuery)).filter((t): t is FolderNode => t !== null);
    }
    return sortFolderTree(base, folderTreeSort);
  }, [pinnedFolderTrees, trimmedQuery, isSearching, folderTreeSort]);

  const searchAutoExpandedFolders = useMemo(() => {
    if (!isSearching) return new Set<string>();
    const newExpanded = new Set<string>();
    filteredTrees.forEach((t: any) => getAutoExpandedPaths(t, newExpanded));
    filteredPinnedTrees.forEach((pinned) => getAutoExpandedPaths(pinned, newExpanded));
    return newExpanded;
  }, [isSearching, filteredTrees, filteredPinnedTrees]);

  const effectiveExpandedFolders = useMemo(() => {
    return new Set([...expandedFolders, ...searchAutoExpandedFolders]);
  }, [expandedFolders, searchAutoExpandedFolders]);

  const filteredAlbumTree = useMemo(() => {
    let base = albumTree.filter((item) => !(item.type === 'album' && item.kind === 'quick'));
    if (isSearching) {
      base = base
        .map((item: any) => filterAlbumTree(item, trimmedQuery))
        .filter((t: AlbumItem | null): t is AlbumItem => t !== null);
    }
    return base;
  }, [albumTree, trimmedQuery, isSearching]);

  const searchAutoExpandedAlbumGroups = useMemo(() => {
    if (!isSearching) return new Set<string>();
    const newExpanded = new Set<string>();
    filteredAlbumTree.forEach((t: any) => getAutoExpandedAlbumGroups(t, newExpanded));
    return newExpanded;
  }, [isSearching, filteredAlbumTree]);

  const effectiveExpandedAlbumGroups = useMemo(() => {
    return new Set([...expandedAlbumGroups, ...searchAutoExpandedAlbumGroups]);
  }, [expandedAlbumGroups, searchAutoExpandedAlbumGroups]);

  const visibleProjects = useMemo(() => {
    if (!isVideoAvailable) return [];
    if (!isSearching) return recentProjects;
    const query = trimmedQuery.toLowerCase();
    return recentProjects.filter((project) => project.name.toLowerCase().includes(query));
  }, [isVideoAvailable, recentProjects, isSearching, trimmedQuery]);

  useEffect(() => {
    if (isSearching && appSettings) {
      const hasPinnedResults = filteredPinnedTrees && filteredPinnedTrees.length > 0;
      const hasBaseResults = filteredTrees && filteredTrees.length > 0;
      const hasAlbumResults = filteredAlbumTree && filteredAlbumTree.length > 0;
      const hasProjectResults = visibleProjects.length > 0;

      const newSections = [...openSections];
      let changed = false;

      if (hasPinnedResults && !newSections.includes('pinned')) {
        newSections.push('pinned');
        changed = true;
      }
      if (hasBaseResults && !newSections.includes('current')) {
        newSections.push('current');
        changed = true;
      }
      if (hasAlbumResults && !newSections.includes('albums')) {
        newSections.push('albums');
        changed = true;
      }
      if (hasProjectResults && !newSections.includes(PROJECTS_SECTION)) {
        newSections.push(PROJECTS_SECTION);
        changed = true;
      }

      if (changed) {
        handleSettingsChange({ ...appSettings, openTreeSections: newSections });
      }
    }
  }, [
    isSearching,
    filteredTrees,
    filteredPinnedTrees,
    filteredAlbumTree,
    visibleProjects,
    openSections,
    handleSettingsChange,
    appSettings,
  ]);

  const isLibraryOpen = !openSections.includes(LIBRARY_COLLAPSED);
  const isPinnedOpen = openSections.includes('pinned');
  const isCurrentOpen = openSections.includes('current');
  const isAlbumsOpen = openSections.includes('albums');
  const isProjectsOpen = openSections.includes(PROJECTS_SECTION);

  const hasVisiblePinnedTrees = filteredPinnedTrees && filteredPinnedTrees.length > 0;
  const hasVisibleAlbums = filteredAlbumTree && filteredAlbumTree.length > 0;
  const showAlbumsSection = hasVisibleAlbums || (!isSearching && filteredAlbumTree.length === 0);
  const hasVisibleProjects = visibleProjects.length > 0;
  const showCounts = showImageCounts && isHovering;

  return (
    <div
      className={clsx(
        'group/sources relative bg-bg-secondary rounded-lg shrink-0 flex flex-col h-full',
        !isResizing && 'transition-[width] duration-300 ease-in-out',
      )}
      style={style}
      onMouseEnter={() => {
        setIsHovering(true);
        if (isVideoAvailable) prefetchRecentProjects();
      }}
      onMouseLeave={() => setIsHovering(false)}
    >
      <PanelHeader title={t('library.folders.sourcesTitle')}>
        <button
          className="p-1.5 rounded-full hover:bg-surface transition-colors disabled:opacity-50 disabled:cursor-not-allowed text-text-secondary hover:text-text-primary"
          disabled={navIndex <= 0}
          onClick={onNavBack}
          data-tooltip={t('library.folders.tooltips.navBack')}
        >
          <ArrowLeft size={16} />
        </button>
        <button
          className="p-1.5 rounded-full hover:bg-surface transition-colors disabled:opacity-50 disabled:cursor-not-allowed text-text-secondary hover:text-text-primary"
          disabled={navIndex >= navHistory.length - 1}
          onClick={onNavForward}
          data-tooltip={t('library.folders.tooltips.navForward')}
        >
          <ArrowRight size={16} />
        </button>
      </PanelHeader>
      <div className="p-2 flex flex-col flex-1 min-h-0">
        <div className="pt-1 pb-2 flex items-center gap-1">
          <div className="flex-1 min-w-0">
            <SearchField
              value={searchQuery}
              onChange={setSearchQuery}
              placeholder={t('library.folders.searchPlaceholder')}
            />
          </div>

          <FolderOptionsMenu
            sort={folderTreeSort}
            onChange={(newSort) => {
              if (appSettings) handleSettingsChange({ ...appSettings, folderTreeSort: newSort });
            }}
            onAddFolder={onOpenFolder}
            onRefresh={refreshAllFolderTrees}
          />
        </div>

        <LayoutGroup id="folder-tree">
          <div ref={scrollRef} className="flex-1 overflow-y-auto" onContextMenu={handleEmptyAreaContextMenu}>
            <CountsVisible.Provider value={showCounts}>
              <LibrarySection isOpen={isLibraryOpen} onToggle={() => toggleSection(LIBRARY_COLLAPSED)} />
            </CountsVisible.Provider>

            {hasVisiblePinnedTrees && (
              <>
                <div>
                  <SectionHeader
                    title={t('library.folders.sections.pinned')}
                    isOpen={isPinnedOpen}
                    onToggle={() => toggleSection('pinned')}
                  />
                </div>
                <AnimatePresence initial={false}>
                  {isPinnedOpen && (
                    <motion.div
                      initial={{ height: 0, opacity: 0 }}
                      animate={{ height: 'auto', opacity: 1 }}
                      exit={{ height: 0, opacity: 0 }}
                      transition={{ duration: 0.2, ease: 'easeInOut' }}
                      className="overflow-hidden"
                    >
                      <div className="pt-1 pb-2">
                        <AnimatePresence>
                          {filteredPinnedTrees.map((pinnedTree, index) => (
                            <motion.div
                              key={`pinned-${pinnedTree.path}`}
                              animate="visible"
                              custom={{ index, total: filteredPinnedTrees.length }}
                              exit="exit"
                              initial={isInstantTransition ? 'visible' : 'hidden'}
                              layout={isInstantTransition ? false : 'position'}
                              variants={{
                                hidden: { opacity: 0, x: -15 },
                                visible: ({ index, total }: VisibleProps) => ({
                                  opacity: 1,
                                  x: 0,
                                  transition: { duration: 0.25, delay: total < 8 ? index * 0.05 : 0 },
                                }),
                                exit: { opacity: 0, x: -15, transition: { duration: 0.2 } },
                              }}
                            >
                              <TreeNode
                                sectionId="pinned"
                                expandedFolders={effectiveExpandedFolders}
                                isExpanded={effectiveExpandedFolders.has(pinnedTree.path)}
                                node={pinnedTree}
                                root={rootContaining(roots, pinnedTree.path)}
                                isTopLevel
                                onContextMenu={onContextMenu}
                                onFolderSelect={onFolderSelect}
                                onToggle={onToggleFolder}
                                selectedPath={selectedPath}
                                pinnedFolders={pinnedFolders}
                                showImageCounts={showImageCounts && isHovering}
                                isInstantTransition={isInstantTransition}
                                folderIcons={folderIcons}
                                isLayoutDragging={isLayoutDragging}
                              />
                            </motion.div>
                          ))}
                        </AnimatePresence>
                      </div>
                    </motion.div>
                  )}
                </AnimatePresence>
              </>
            )}

            {showAlbumsSection && (
              <>
                <div>
                  <SectionHeader
                    title={t('library.folders.sections.albums')}
                    isOpen={isAlbumsOpen}
                    onToggle={() => toggleSection('albums')}
                    drop={ALBUMS_ROOT_DROP}
                    disabled={isLayoutDragging}
                    action={
                      <SectionAction
                        label={t('contextMenus.albums.newAlbumOrGroup')}
                        onClick={(e) => {
                          const rect = e.currentTarget.getBoundingClientRect();
                          showContextMenu(rect.left, rect.bottom + 5, albumCreateOptions(t, null, null));
                        }}
                      />
                    }
                  />
                </div>
                <AnimatePresence>
                  {isAlbumsOpen && (
                    <motion.div
                      initial={{ height: 0, opacity: 0 }}
                      animate={{ height: 'auto', opacity: 1 }}
                      exit={{ height: 0, opacity: 0 }}
                      className="overflow-hidden"
                      onContextMenu={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        onAlbumContextMenu(e, null);
                      }}
                    >
                      <div className="pt-1 pb-2">
                        <AnimatePresence>
                          {filteredAlbumTree.map((item) => (
                            <motion.div
                              key={`albums-${item.id}`}
                              initial={{ opacity: 0, height: 0, x: -15 }}
                              animate={{ opacity: 1, height: 'auto', x: 0 }}
                              exit={{ opacity: 0, height: 0, x: -15, overflow: 'hidden' }}
                              transition={{ duration: 0.2 }}
                              layout="position"
                            >
                              <AlbumTreeNode
                                sectionId="albums"
                                item={item}
                                expandedGroups={effectiveExpandedAlbumGroups}
                                onToggle={toggleAlbumGroup}
                                onSelectAlbum={onSelectAlbum}
                                onContextMenu={onAlbumContextMenu}
                                selectedAlbumId={activeAlbumId}
                                showImageCounts={showImageCounts && isHovering}
                                isLayoutDragging={isLayoutDragging}
                                targetAlbumId={targetAlbumId}
                              />
                            </motion.div>
                          ))}
                        </AnimatePresence>
                        {filteredAlbumTree.length === 0 && !isSearching && (
                          <motion.div layout="position">
                            <Text variant={TextVariants.small} className="p-2 text-center">
                              {t('library.folders.noAlbums')}
                            </Text>
                          </motion.div>
                        )}
                      </div>
                    </motion.div>
                  )}
                </AnimatePresence>
              </>
            )}

            {hasVisibleProjects && (
              <>
                <div>
                  <SectionHeader
                    title={t('library.folders.sections.recentProjects')}
                    isOpen={isProjectsOpen}
                    onToggle={() => toggleSection(PROJECTS_SECTION)}
                    action={
                      <SectionAction
                        label={t('contextMenus.library.newVideoProject')}
                        onClick={newVideoProject}
                        shortcut="new_video_project"
                      />
                    }
                  />
                </div>
                <AnimatePresence>
                  {isProjectsOpen && (
                    <motion.div
                      initial={{ height: 0, opacity: 0 }}
                      animate={{ height: 'auto', opacity: 1 }}
                      exit={{ height: 0, opacity: 0 }}
                      className="overflow-hidden"
                    >
                      <div className="pt-1 pb-2">
                        <AnimatePresence>
                          {visibleProjects.slice(0, PROJECTS_SHOWN).map((project) => (
                            <motion.div
                              key={`projects-${project.path}`}
                              initial={{ opacity: 0, height: 0, x: -15 }}
                              animate={{ opacity: 1, height: 'auto', x: 0 }}
                              exit={{ opacity: 0, height: 0, x: -15, overflow: 'hidden' }}
                              transition={{ duration: 0.2 }}
                              layout="position"
                            >
                              <ProjectRow
                                path={project.path}
                                name={project.name}
                                isActive={project.path === openProjectPath}
                                isLayoutDragging={isLayoutDragging}
                              />
                            </motion.div>
                          ))}
                        </AnimatePresence>
                        {visibleProjects.length > PROJECTS_SHOWN && (
                          <motion.div layout="position">
                            <MoreProjectsRow />
                          </motion.div>
                        )}
                      </div>
                    </motion.div>
                  )}
                </AnimatePresence>
              </>
            )}

            <ImmichSection
              header={
                <SectionHeader
                  title={t('immich.section.title')}
                  isOpen={openSections.includes('immich')}
                  onToggle={() => toggleSection('immich')}
                />
              }
              isOpen={openSections.includes('immich')}
              onSelectAlbum={onSelectAlbum}
              searchQuery={searchQuery}
              selectedAlbumId={activeAlbumId}
              showImageCounts={showImageCounts && isHovering}
            />

            {(filteredTrees.length > 0 || !isSearching) && (
              <>
                <div>
                  <SectionHeader
                    title={t('library.folders.sections.folders')}
                    isOpen={isCurrentOpen}
                    onToggle={() => toggleSection('current')}
                    action={<SectionAction label={t('library.folders.addFolder')} onClick={onOpenFolder} />}
                  />
                </div>
                <AnimatePresence initial={false}>
                  {isCurrentOpen && (
                    <motion.div
                      initial={{ height: 0, opacity: 0 }}
                      animate={{ height: 'auto', opacity: 1 }}
                      exit={{ height: 0, opacity: 0 }}
                      transition={{ duration: 0.2, ease: 'easeInOut' }}
                      className="overflow-hidden"
                    >
                      <div className="pt-1">
                        {filteredTrees.length === 0 && (
                          <Text
                            variant={TextVariants.small}
                            className={clsx('p-2 text-center', isLoading && 'animate-pulse')}
                          >
                            {isLoading ? t('library.folders.loading') : t('library.folders.none')}
                          </Text>
                        )}
                        <AnimatePresence>
                          {filteredTrees.map((tree, index) => (
                            <motion.div
                              key={`current-${tree.path}`}
                              animate="visible"
                              custom={{ index, total: filteredTrees.length }}
                              exit="exit"
                              initial={isInstantTransition ? 'visible' : 'hidden'}
                              layout={isInstantTransition ? false : 'position'}
                              variants={{
                                hidden: { opacity: 0, x: -15 },
                                visible: ({ index, total }: VisibleProps) => ({
                                  opacity: 1,
                                  x: 0,
                                  transition: { duration: 0.25, delay: total < 8 ? index * 0.05 : 0 },
                                }),
                                exit: { opacity: 0, x: -15, transition: { duration: 0.2 } },
                              }}
                            >
                              <TreeNode
                                sectionId="current"
                                expandedFolders={effectiveExpandedFolders}
                                isExpanded={effectiveExpandedFolders.has(tree.path)}
                                node={tree}
                                root={rootOf(tree.path)}
                                isTopLevel
                                onContextMenu={onContextMenu}
                                onFolderSelect={onFolderSelect}
                                onToggle={onToggleFolder}
                                selectedPath={selectedPath}
                                pinnedFolders={pinnedFolders}
                                showImageCounts={showImageCounts && isHovering}
                                isInstantTransition={isInstantTransition}
                                folderIcons={folderIcons}
                                isLayoutDragging={isLayoutDragging}
                              />
                            </motion.div>
                          ))}
                        </AnimatePresence>
                      </div>
                    </motion.div>
                  )}
                </AnimatePresence>
              </>
            )}

            <CountsVisible.Provider value={showCounts}>
              <KeywordsSection
                isOpen={openSections.includes('keywords')}
                onToggle={() => toggleSection('keywords')}
                searchQuery={searchQuery}
                isLayoutDragging={isLayoutDragging}
              />
              <BrowseBySection isOpen={openSections.includes('browseBy')} onToggle={() => toggleSection('browseBy')} />
            </CountsVisible.Provider>

            {!filteredTrees.length &&
              !hasVisiblePinnedTrees &&
              !hasVisibleAlbums &&
              !hasVisibleProjects &&
              !hasVisibleKeywords &&
              isSearching && <Text className="p-2 text-center">{t('library.folders.noFoldersFound')}</Text>}
          </div>
        </LayoutGroup>
      </div>
    </div>
  );
}

export default memo(FolderTree);
