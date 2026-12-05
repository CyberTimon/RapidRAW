import {
  Folder,
  FolderOpen,
  ChevronRight,
  ChevronUp,
  ChevronDown,
  Album as AlbumIcon,
  Plus,
  Plane,
  Mountain,
  Sun,
  Camera,
  Map,
  Heart,
  Star,
  Users,
  User,
  Car,
  Briefcase,
  Check,
  MoveRight,
  ArrowLeft,
  ArrowRight,
  FolderPlus,
  RefreshCw,
  Menu,
  Clapperboard,
} from 'lucide-react';
import clsx from 'clsx';
import { motion, AnimatePresence, LayoutGroup } from 'framer-motion';
import { memo, useState, useMemo, useEffect, useRef, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { useDroppable } from '@dnd-kit/core';
import Text from '../../ui/Text';
import PanelHeader from '../../ui/PanelHeader';
import SearchField from '../../ui/SearchField';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useShallow } from 'zustand/react/shallow';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useUIStore } from '../../../store/useUIStore';
import { AlbumItem, AlbumGroup, Album, ImageFlag, SortDirection, type FolderNode } from '../../../types/library';
import { Invokes } from '../../../types/invokes';
import { FolderTreeSort } from '../../../types/settings';
import { useLibraryActions } from '../../../hooks/useLibraryActions';
import { colorView, countFlaggedImages, FLAG_ICONS, SourceView } from '../../../utils/imageFlags';
import { COLOR_LABELS } from '../../../utils/adjustments';
import { useShortcut } from '../../../hooks/useShortcuts';
import { useContextMenu } from '../../../context/ContextMenuContext';
import type { ShortcutAction } from '../../../utils/keyboardUtils';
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
  onSelectFlagView(flagView: SourceView | null): void;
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

const ALBUM_ICONS: Record<string, React.ElementType> = {
  plane: Plane,
  mountain: Mountain,
  sun: Sun,
  camera: Camera,
  map: Map,
  heart: Heart,
  star: Star,
  users: Users,
  user: User,
  car: Car,
  briefcase: Briefcase,
};

const FLAG_VIEWS = [
  { flag: ImageFlag.Pick, labelKey: 'library.folders.flagViews.picked' },
  { flag: ImageFlag.Reject, labelKey: 'library.folders.flagViews.rejected' },
] as const;
const NO_PINNED_FOLDERS: string[] = [];
const NO_FOLDER_ICONS: Record<string, string> = {};
const DEFAULT_OPEN_SECTIONS = ['current'];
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
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

function SectionHeader({
  title,
  isOpen,
  onToggle,
  action,
}: {
  title: string;
  isOpen: boolean;
  onToggle: () => void;
  action?: ReactNode;
}) {
  return (
    <div
      className="flex items-center justify-between w-full px-1 py-1.5 cursor-pointer group rounded-md hover:bg-surface/30 transition-colors"
      onClick={onToggle}
    >
      <Text as="div" variant={TextVariants.small} weight={TextWeights.bold} className="flex items-center min-w-0">
        <div className="p-0.5 rounded-md transition-colors">
          {isOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        </div>
        <span className="ml-1 uppercase tracking-wider select-none truncate">{title}</span>
      </Text>
      {action}
    </div>
  );
}

function FlagViewCount({ view }: { view: SourceView }) {
  const imageList = useLibraryStore((state) => state.imageList);
  const scopeFlags = useLibraryStore((state) => state.scopeFlags);
  const isGroupingActive = useSettingsStore((state) => (state.appSettings?.grouping ?? 'off') !== 'off');
  const count = useMemo(
    () => countFlaggedImages(scopeFlags, imageList, view, isGroupingActive),
    [scopeFlags, imageList, view, isGroupingActive],
  );

  return (
    <>
      {count !== null && (
        <Text
          as="span"
          variant={TextVariants.small}
          color={TextColors.secondary}
          className="ml-auto min-w-8 shrink-0 text-right tabular-nums"
        >
          {count}
        </Text>
      )}
      <div className="w-5 h-5 shrink-0" aria-hidden="true" />
    </>
  );
}

function SourceViewRow({
  view,
  label,
  icon,
  isSelected,
  onSelect,
}: {
  view: SourceView;
  label: string;
  icon: ReactNode;
  isSelected: boolean;
  onSelect(view: SourceView | null): void;
}) {
  return (
    <Text as="div" color={TextColors.primary} weight={TextWeights.medium}>
      <div
        className={clsx('flex items-center gap-2 p-1.5 rounded-md transition-colors cursor-pointer', {
          'bg-surface': isSelected,
          'hover:bg-card-active': !isSelected,
        })}
        onClick={() => onSelect(isSelected ? null : view)}
      >
        <div className="w-5 h-5 flex items-center justify-center p-0.5 text-text-secondary shrink-0">{icon}</div>
        <span className="min-w-0 flex-1 select-none truncate">{label}</span>
        <FlagViewCount view={view} />
      </div>
    </Text>
  );
}

function SectionAction({ label, onClick, shortcut }: { label: string; onClick(): void; shortcut?: ShortcutAction }) {
  const shortcutProps = useShortcut(shortcut);
  return (
    <button
      className="p-0.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-surface transition opacity-0 group-hover/sources:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:opacity-100"
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
      data-tooltip={label}
      aria-label={label}
      {...shortcutProps}
    >
      <Plus size={14} />
    </button>
  );
}

const rowClassName = (isSelected: boolean, isDropTarget: boolean) =>
  clsx('flex items-center gap-2 p-1.5 rounded-md transition-colors cursor-pointer', {
    'bg-surface': isSelected && !isDropTarget,
    'hover:bg-card-active': !isSelected && !isDropTarget,
    'bg-accent/20': isDropTarget,
  });

function RowIcon({ icon: Icon, iconKey }: { icon: React.ElementType; iconKey: string }) {
  return (
    <AnimatePresence mode="wait" initial={false}>
      <motion.div
        key={iconKey}
        initial={{ opacity: 0, scale: 0.5 }}
        animate={{ opacity: 1, scale: 1 }}
        exit={{ opacity: 0, scale: 0.5 }}
        transition={{ duration: 0.15 }}
        className="absolute flex items-center justify-center"
      >
        <Icon size={16} />
      </motion.div>
    </AnimatePresence>
  );
}

const getAlbumImageCount = (item: any): number => {
  if (item.type === 'album' && item.images) {
    return item.images.length;
  }
  if (item.type === 'group' && item.children) {
    return item.children.reduce((sum: number, child: any) => sum + getAlbumImageCount(child), 0);
  }
  return 0;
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
}) {
  const isGroup = item.type === 'group';
  const isExpanded = expandedGroups.has(item.id);
  const isSelected = item.id === selectedAlbumId;
  const imageCount = getAlbumImageCount(item);

  const { setNodeRef, isOver, active } = useDroppable({
    id: `album-${sectionId}-${item.id}`,
    data: { type: 'album', id: item.id },
    disabled: isGroup || isLayoutDragging,
  });

  const isImageDrag = active?.data?.current?.type === 'library-image';
  const isDropTarget = isOver && isImageDrag && !isGroup;

  let ItemIcon: React.ElementType = isGroup ? (isExpanded ? FolderOpen : Folder) : AlbumIcon;
  if (item.icon && ALBUM_ICONS[item.icon]) {
    ItemIcon = ALBUM_ICONS[item.icon];
  }
  if (isDropTarget) {
    ItemIcon = MoveRight;
  }

  const iconKey = isDropTarget
    ? 'drop-target'
    : item.icon || (isGroup ? (isExpanded ? 'group-open' : 'group-closed') : 'album');

  return (
    <Text as="div" color={TextColors.primary} weight={TextWeights.medium}>
      <div
        ref={setNodeRef}
        className={rowClassName(isSelected, isDropTarget)}
        onClick={() => (isGroup ? onToggle(item.id) : onSelectAlbum(item.id, item.name, (item as Album).images))}
        onContextMenu={(e) => onContextMenu(e, item)}
      >
        <div className="relative w-5 h-5 flex items-center justify-center p-0.5 rounded-sm text-text-secondary shrink-0">
          <RowIcon icon={ItemIcon} iconKey={iconKey} />
        </div>

        <span onDoubleClick={() => isGroup && onToggle(item.id)} className="min-w-0 flex-1 select-none">
          <span className="block truncate">{item.name}</span>
        </span>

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

        {isGroup && (
          <div
            className="text-text-secondary p-0.5 rounded-sm hover:bg-surface/50"
            onClick={(e) => {
              e.stopPropagation();
              onToggle(item.id);
            }}
          >
            {isExpanded ? <ChevronUp size={16} /> : <ChevronDown size={16} />}
          </div>
        )}
        {!isGroup && <div className="w-5 h-5 shrink-0" aria-hidden="true" />}
      </div>

      <AnimatePresence>
        {isGroup && isExpanded && (item as AlbumGroup).children.length > 0 && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            className="pl-1 border-l-[1.5px] border-border-color/50 ml-3.75 overflow-hidden"
          >
            <div className="py-1">
              <AnimatePresence>
                {(item as AlbumGroup).children.map((child) => (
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

const TreeNode = memo(function TreeNode({
  sectionId,
  expandedFolders,
  isExpanded,
  node,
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

  const { setNodeRef, isOver, active } = useDroppable({
    id: `folder-${sectionId}-${node.path}`,
    data: { type: 'folder', path: node.path },
    disabled: isLayoutDragging,
  });

  const isImageDrag = active?.data?.current?.type === 'library-image';
  const isDropTarget = isOver && isImageDrag;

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
        ref={setNodeRef}
        className={rowClassName(isSelected, isDropTarget)}
        onClick={handleNameClick}
        onContextMenu={(e: any) => onContextMenu(e, node.path, isPinned)}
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

        <span onDoubleClick={handleNameDoubleClick} className="min-w-0 flex-1 select-none">
          <span className="block truncate">{node.name}</span>
        </span>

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
  onSelectFlagView,
  onToggleFolder,
  onOpenFolder,
  onNavBack,
  onNavForward,
  style,
  isInstantTransition,
}: FolderTreeProps) {
  const { t } = useTranslation();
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
    flagView: activeFlagView,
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
      flagView: state.flagView,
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
  const pinnedFolders = appSettings?.pinnedFolders || NO_PINNED_FOLDERS;
  const openSections = appSettings?.openTreeSections ?? DEFAULT_OPEN_SECTIONS;
  const showImageCounts = appSettings?.enableFolderImageCounts ?? false;
  const folderIcons = appSettings?.folderIcons || NO_FOLDER_ICONS;
  const folderTreeSort: FolderTreeSort = appSettings?.folderTreeSort || DEFAULT_FOLDER_TREE_SORT;

  const { refreshAllFolderTrees } = useLibraryActions();

  useEffect(() => {
    invoke(Invokes.GetAlbums).then((res: any) => useLibraryStore.getState().setLibrary({ albumTree: res }));
  }, []);

  useEffect(() => {
    if (isVideoAvailable) prefetchRecentProjects();
  }, [isVideoAvailable]);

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

  const trimmedQuery = searchQuery.trim();
  const isSearching = trimmedQuery.length > 1;

  const filteredTrees = useMemo(() => {
    let base = folderTrees;
    if (isSearching) {
      base = base.map((tree: any) => filterTree(tree, trimmedQuery)).filter((t: any) => t !== null);
    }
    return sortFolderTree(base, folderTreeSort);
  }, [folderTrees, trimmedQuery, isSearching, folderTreeSort]);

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
    let base = albumTree;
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

  const isPinnedOpen = openSections.includes('pinned');
  const isCurrentOpen = openSections.includes('current');
  const isAlbumsOpen = openSections.includes('albums');
  // Stored inverted so the section starts open for users whose saved settings predate it.
  const isFlagsOpen = !openSections.includes('flagsCollapsed');

  const visibleFlagViews = FLAG_VIEWS.filter(
    ({ labelKey }) => !isSearching || t(labelKey).toLowerCase().includes(trimmedQuery.toLowerCase()),
  );
  const showFlagsSection = !!selectedPath && visibleFlagViews.length > 0;
  const isColorsOpen = !openSections.includes('colorsCollapsed');
  const visibleColorViews = COLOR_LABELS.map((label) => ({
    ...label,
    label: t(`contextMenus.colors.${label.name}`, {
      defaultValue: label.name.charAt(0).toUpperCase() + label.name.slice(1),
    }),
  })).filter(({ label }) => !isSearching || label.toLowerCase().includes(trimmedQuery.toLowerCase()));
  const showColorsSection = !!selectedPath && visibleColorViews.length > 0;
  const isProjectsOpen = openSections.includes(PROJECTS_SECTION);

  const hasVisiblePinnedTrees = filteredPinnedTrees && filteredPinnedTrees.length > 0;
  const hasVisibleAlbums = filteredAlbumTree && filteredAlbumTree.length > 0;
  const showAlbumsSection = hasVisibleAlbums || (!isSearching && albumTree.length === 0);
  const hasVisibleProjects = visibleProjects.length > 0;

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
          <div className="flex-1 overflow-y-auto" onContextMenu={handleEmptyAreaContextMenu}>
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

            {showFlagsSection && (
              <>
                <div>
                  <SectionHeader
                    title={t('library.folders.sections.flags')}
                    isOpen={isFlagsOpen}
                    onToggle={() => toggleSection('flagsCollapsed')}
                  />
                </div>
                <AnimatePresence initial={false}>
                  {isFlagsOpen && (
                    <motion.div
                      initial={{ height: 0, opacity: 0 }}
                      animate={{ height: 'auto', opacity: 1 }}
                      exit={{ height: 0, opacity: 0 }}
                      transition={{ duration: 0.2, ease: 'easeInOut' }}
                      className="overflow-hidden"
                    >
                      <div className="pt-1 pb-2">
                        {visibleFlagViews.map(({ flag, labelKey }) => {
                          const FlagIcon = FLAG_ICONS[flag];
                          return (
                            <SourceViewRow
                              key={flag}
                              view={flag}
                              label={t(labelKey)}
                              icon={<FlagIcon size={16} />}
                              isSelected={activeFlagView === flag}
                              onSelect={onSelectFlagView}
                            />
                          );
                        })}
                      </div>
                    </motion.div>
                  )}
                </AnimatePresence>
              </>
            )}

            {showColorsSection && (
              <>
                <div>
                  <SectionHeader
                    title={t('library.folders.sections.colorLabels')}
                    isOpen={isColorsOpen}
                    onToggle={() => toggleSection('colorsCollapsed')}
                  />
                </div>
                <AnimatePresence initial={false}>
                  {isColorsOpen && (
                    <motion.div
                      initial={{ height: 0, opacity: 0 }}
                      animate={{ height: 'auto', opacity: 1 }}
                      exit={{ height: 0, opacity: 0 }}
                      transition={{ duration: 0.2, ease: 'easeInOut' }}
                      className="overflow-hidden"
                    >
                      <div className="pt-1 pb-2">
                        {visibleColorViews.map(({ name, color, label }) => {
                          const view = colorView(name);
                          return (
                            <SourceViewRow
                              key={view}
                              view={view}
                              label={label}
                              icon={<span className="w-3 h-3 rounded-full" style={{ backgroundColor: color }} />}
                              isSelected={activeFlagView === view}
                              onSelect={onSelectFlagView}
                            />
                          );
                        })}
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
                    action={
                      <SectionAction
                        label={t('contextMenus.albums.newAlbum')}
                        onClick={() =>
                          useUIStore.getState().setUI({ albumActionTarget: null, isCreateAlbumModalOpen: true })
                        }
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
                          {filteredAlbumTree.map((item: any) => (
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
                              />
                            </motion.div>
                          ))}
                        </AnimatePresence>
                        {albumTree.length === 0 && !isSearching && (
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

            {filteredTrees && filteredTrees.length > 0 && (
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
                        <AnimatePresence>
                          {filteredTrees.map((tree: any, index: number) => (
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

            {!filteredTrees?.length &&
              !hasVisiblePinnedTrees &&
              !hasVisibleAlbums &&
              !showFlagsSection &&
              !hasVisibleProjects &&
              isSearching && <Text className="p-2 text-center">{t('library.folders.noFoldersFound')}</Text>}

            {folderTrees.length === 0 && pinnedFolderTrees.length === 0 && !isSearching && (
              <div className="pt-1">
                {isLoading ? (
                  <Text className="animate-pulse p-2">{t('library.folders.loading')}</Text>
                ) : (
                  <Text className="p-2">{t('library.folders.openFolderInstruction')}</Text>
                )}
              </div>
            )}
          </div>
        </LayoutGroup>
      </div>
    </div>
  );
}

export default memo(FolderTree);
