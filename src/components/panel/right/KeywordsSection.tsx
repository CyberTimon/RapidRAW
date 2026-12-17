import { useMemo, useState, type MouseEvent } from 'react';
import {
  Check,
  Combine,
  FileEdit,
  Filter,
  FolderInput,
  Home,
  ListFilter,
  ListPlus,
  Lock,
  MoveRight,
  Plus,
  Replace,
  Share,
  Tag,
  Tags,
  Trash2,
} from 'lucide-react';
import { useDraggable, useDroppable, type Active } from '@dnd-kit/core';
import { List, type RowComponentProps } from 'react-window';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import { useShallow } from 'zustand/react/shallow';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { filterLibrary, findKeyword, keywordChip, showLibraryPhotos } from '../../../store/useNavigatorStore';
import { openSmartAlbumEditor, useOrganizeStore } from '../../../store/useOrganizeStore';
import Text from '../../ui/Text';
import { TextVariants } from '../../../types/typography';
import { KeywordFlags, KeywordNode } from '../../../types/organize';
import { Option, OPTION_SEPARATOR } from '../../../types/ui';
import {
  assignKeyword,
  createKeyword,
  deleteKeyword,
  mergeKeyword,
  moveKeyword,
  renameKeyword,
  setKeywordFlags,
} from '../../../utils/libraryOps';
import CreateFolderModal from '../../modals/CreateFolderModal';
import KeywordSynonymsModal from '../../modals/KeywordSynonymsModal';
import RenameFolderModal from '../../modals/RenameFolderModal';
import { NavRow, ROW_SPACER, RowToggle, SectionAction, SectionBody, SectionHeader } from './NavigatorParts';

export const chipMenu = (t: TFunction, chip: string, name: string, activeChips: string[]): Option[] => [
  { label: t('library.navigator.menu.showPhotos'), icon: Filter, onClick: () => showLibraryPhotos(chip) },
  {
    label: t('library.navigator.menu.addToFilter'),
    icon: ListPlus,
    disabled: activeChips.includes(chip),
    onClick: () => filterLibrary(chip, true),
  },
  {
    label: t('library.smartAlbum.save'),
    icon: ListFilter,
    onClick: () => openSmartAlbumEditor({ name, rule: chip }),
  },
];

type KeywordEdit = { mode: 'create' | 'rename' | 'synonym'; node: KeywordNode | null } | null;

export const filterKeywords = (nodes: KeywordNode[], query: string): KeywordNode[] =>
  nodes.flatMap((node) => {
    const children = filterKeywords(node.children, query);
    const matches =
      node.name.toLowerCase().includes(query) || node.synonyms.some((synonym) => synonym.toLowerCase().includes(query));
    return matches || children.length > 0 ? [{ ...node, children: matches ? node.children : children }] : [];
  });

const collectIds = (nodes: KeywordNode[], ids: Set<string>) => {
  nodes.forEach((node) => {
    if (node.children.length > 0) {
      ids.add(node.id);
      collectIds(node.children, ids);
    }
  });
  return ids;
};

const acceptsDrop = (active: Active | null, node: KeywordNode | null) => {
  const data = active?.data.current;
  if (data?.type === 'library-image') return !!node;
  if (data?.type !== 'navigator-keyword') return false;
  if (!node) return true;
  if (data.id === node.id) return false;
  const dragged = findKeyword(useOrganizeStore.getState().keywordTree, data.id);
  return !!dragged && !findKeyword(dragged.children, node.id);
};

const ROW_HEIGHT = 32;
const MAX_VISIBLE_ROWS = 14;
const LEVEL_INDENT = 20.5;
const GUIDE_OFFSET = 15;

interface KeywordEntry {
  node: KeywordNode;
  depth: number;
}

const flattenVisible = (nodes: KeywordNode[], expanded: Set<string>, depth = 0, out: KeywordEntry[] = []) => {
  nodes.forEach((node) => {
    out.push({ node, depth });
    if (node.children.length > 0 && expanded.has(node.id)) flattenVisible(node.children, expanded, depth + 1, out);
  });
  return out;
};

interface KeywordRowProps {
  entries: KeywordEntry[];
  expanded: Set<string>;
  activeChips: string[];
  onToggle(id: string): void;
  onContextMenu(event: MouseEvent, node: KeywordNode): void;
  isLayoutDragging: boolean;
}

function KeywordRow({
  index,
  style,
  ariaAttributes,
  entries,
  expanded,
  activeChips,
  onToggle,
  onContextMenu,
  isLayoutDragging,
}: RowComponentProps<KeywordRowProps>) {
  const { t } = useTranslation();
  const { node, depth } = entries[index];
  const hasChildren = node.children.length > 0;
  const isOpen = hasChildren && expanded.has(node.id);
  const chip = keywordChip(node.path);
  const drag = useDraggable({
    id: `keyword-drag-${node.id}`,
    data: { type: 'navigator-keyword', id: node.id, path: node.path, label: node.name, icon: Tag },
    disabled: isLayoutDragging,
  });
  const drop = useDroppable({
    id: `keyword-${node.id}`,
    data: { type: 'keyword', id: node.id, path: node.path },
    disabled: isLayoutDragging,
  });
  const isDropTarget = drop.isOver && acceptsDrop(drop.active, node);

  return (
    <div {...ariaAttributes} style={{ ...style, paddingLeft: depth * LEVEL_INDENT }} className="relative">
      {Array.from({ length: depth }, (_, level) => (
        <span
          key={level}
          className="absolute inset-y-0 border-l-[1.5px] border-border-color/50"
          style={{ left: GUIDE_OFFSET + level * LEVEL_INDENT }}
        />
      ))}
      <NavRow
        rowRef={(element) => {
          drag.setNodeRef(element);
          drop.setNodeRef(element);
        }}
        dragProps={{ ...drag.attributes, ...drag.listeners }}
        icon={isDropTarget ? MoveRight : hasChildren ? Tags : Tag}
        iconKey={isDropTarget ? 'drop-target' : hasChildren ? 'keyword-group' : 'keyword'}
        label={node.name}
        count={node.count}
        isSelected={activeChips.includes(chip)}
        isDropTarget={isDropTarget}
        tooltip={
          node.synonyms.length > 0 ? t('library.navigator.synonyms', { list: node.synonyms.join(', ') }) : undefined
        }
        onClick={(event) => filterLibrary(chip, event.ctrlKey || event.metaKey)}
        onContextMenu={(event) => onContextMenu(event, node)}
        trailing={
          <>
            {node.flags.private && (
              <Lock
                size={12}
                className="shrink-0 text-text-tertiary"
                data-tooltip={t('library.navigator.menu.private')}
              />
            )}
            {hasChildren ? <RowToggle isOpen={isOpen} onToggle={() => onToggle(node.id)} /> : ROW_SPACER}
          </>
        }
      />
    </div>
  );
}

interface KeywordsSectionProps {
  isOpen: boolean;
  onToggle(): void;
  searchQuery: string;
  isLayoutDragging: boolean;
}

export default function KeywordsSection({ isOpen, onToggle, searchQuery, isLayoutDragging }: KeywordsSectionProps) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const keywords = useOrganizeStore((state) => (state.keywordTreeLoaded ? state.keywordTree : null));
  const { activeChips, selectionCount } = useLibraryStore(
    useShallow((state) => ({
      activeChips: state.searchCriteria.tags,
      selectionCount: state.multiSelectedPaths.length,
    })),
  );
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [edit, setEdit] = useState<KeywordEdit>(null);

  const query = searchQuery.trim().toLowerCase();
  const isSearching = query.length > 1;
  const visible = useMemo(
    () => (keywords && isSearching ? filterKeywords(keywords, query) : (keywords ?? [])),
    [keywords, isSearching, query],
  );
  const effectiveExpanded = useMemo(
    () => (isSearching ? collectIds(visible, new Set(expanded)) : expanded),
    [isSearching, visible, expanded],
  );
  const entries = useMemo(() => flattenVisible(visible, effectiveExpanded), [visible, effectiveExpanded]);

  if (!keywords || (isSearching && visible.length === 0)) return null;

  const toggleNode = (id: string) =>
    setExpanded((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const pickKeyword = (nodes: KeywordNode[], exclude: string, hereLabel: string, onPick: (node: KeywordNode) => void) =>
    nodes
      .filter((node) => node.id !== exclude)
      .map((node): Option => {
        const children = pickKeyword(node.children, exclude, hereLabel, onPick);
        return children.length > 0
          ? {
              label: node.name,
              icon: Tags,
              submenu: [
                { label: hereLabel, icon: Check, onClick: () => onPick(node) },
                { type: OPTION_SEPARATOR },
                ...children,
              ],
            }
          : { label: node.name, icon: Tag, onClick: () => onPick(node) };
      });

  const flagOption = (node: KeywordNode, flag: keyof KeywordFlags, label: string): Option => ({
    label,
    icon: node.flags[flag] ? Check : undefined,
    disabled: flag !== 'private' && node.flags.private,
    onClick: () => void setKeywordFlags(node, { ...node.flags, [flag]: !node.flags[flag] }),
  });

  const handleContextMenu = (event: MouseEvent, node: KeywordNode) => {
    event.preventDefault();
    event.stopPropagation();
    const chip = keywordChip(node.path);
    const mergeTargets = pickKeyword(
      keywords,
      node.id,
      t('library.navigator.menu.mergeHere'),
      (into) => void mergeKeyword(node, into),
    );
    const moveTargets = pickKeyword(
      keywords,
      node.id,
      t('contextMenus.albums.moveHere'),
      (parent) => void moveKeyword(node, parent.id),
    );
    showContextMenu(event.clientX, event.clientY, [
      ...chipMenu(t, chip, node.name, activeChips),
      {
        label: t('library.navigator.menu.assignToSelection', { count: selectionCount }),
        icon: Tag,
        disabled: selectionCount === 0,
        onClick: () => void assignKeyword(useLibraryStore.getState().multiSelectedPaths, node.path),
      },
      { type: OPTION_SEPARATOR },
      {
        label: t('library.navigator.menu.newKeywordHere'),
        icon: Plus,
        onClick: () => setEdit({ mode: 'create', node }),
      },
      {
        label: t('library.navigator.menu.renameKeyword'),
        icon: FileEdit,
        onClick: () => setEdit({ mode: 'rename', node }),
      },
      {
        label: t('library.navigator.menu.editSynonyms'),
        icon: Replace,
        onClick: () => setEdit({ mode: 'synonym', node }),
      },
      {
        label: t('library.navigator.menu.mergeInto'),
        icon: Combine,
        disabled: mergeTargets.length === 0,
        submenu: mergeTargets,
      },
      {
        label: t('library.navigator.menu.moveTo'),
        icon: FolderInput,
        submenu: [
          {
            label: t('library.navigator.menu.topLevel'),
            icon: Home,
            onClick: () => void moveKeyword(node, null),
          },
          ...(moveTargets.length > 0 ? [{ type: OPTION_SEPARATOR }, ...moveTargets] : []),
        ],
      },
      {
        label: t('library.navigator.menu.exportRules'),
        icon: Share,
        submenu: [
          flagOption(node, 'includeOnExport', t('library.navigator.menu.includeOnExport')),
          flagOption(node, 'exportParents', t('library.navigator.menu.exportParents')),
          flagOption(node, 'exportSynonyms', t('library.navigator.menu.exportSynonyms')),
          flagOption(node, 'private', t('library.navigator.menu.private')),
        ],
      },
      { type: OPTION_SEPARATOR },
      {
        label: t('library.navigator.menu.deleteKeyword'),
        icon: Trash2,
        isDestructive: true,
        onClick: () => void deleteKeyword(node),
      },
    ]);
  };

  return (
    <>
      <div>
        <SectionHeader
          title={t('library.navigator.sections.keywords')}
          isOpen={isOpen || isSearching}
          onToggle={onToggle}
          drop={{
            id: 'keywords-root',
            data: { type: 'keywords-root' },
            accepts: (active) => acceptsDrop(active, null),
          }}
          disabled={isLayoutDragging}
          action={
            <SectionAction
              label={t('library.navigator.menu.newKeyword')}
              onClick={() => setEdit({ mode: 'create', node: null })}
            />
          }
        />
      </div>
      <SectionBody isOpen={isOpen || isSearching}>
        {entries.length === 0 && (
          <Text variant={TextVariants.small} className="p-2 text-center">
            {t('library.keywording.none')}
          </Text>
        )}
        <List
          style={{ height: Math.min(entries.length, MAX_VISIBLE_ROWS) * ROW_HEIGHT }}
          rowCount={entries.length}
          rowHeight={ROW_HEIGHT}
          rowComponent={KeywordRow}
          rowProps={{
            entries,
            expanded: effectiveExpanded,
            activeChips,
            onToggle: toggleNode,
            onContextMenu: handleContextMenu,
            isLayoutDragging,
          }}
        />
      </SectionBody>
      <CreateFolderModal
        isOpen={edit?.mode === 'create'}
        onClose={() => setEdit(null)}
        onSave={(name) => void createKeyword(edit?.node?.id ?? null, name)}
        title={t('library.navigator.modals.newKeyword')}
        placeholder={t('library.navigator.modals.keywordPlaceholder')}
        buttonText={t('modals.createFolder.create')}
      />
      <KeywordSynonymsModal node={edit?.mode === 'synonym' ? edit.node : null} onClose={() => setEdit(null)} />
      <RenameFolderModal
        currentName={edit?.mode === 'rename' ? (edit.node?.name ?? '') : ''}
        isOpen={edit?.mode === 'rename'}
        onClose={() => setEdit(null)}
        onSave={(name) => edit?.node && void renameKeyword(edit.node, name)}
        title={t('library.navigator.modals.renameKeyword')}
        placeholder={t('library.navigator.modals.keywordPlaceholder')}
      />
    </>
  );
}
