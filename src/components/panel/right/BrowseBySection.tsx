import { useEffect, useState, type MouseEvent } from 'react';
import { Aperture, CalendarDays, Camera, FileType, MapPin } from 'lucide-react';
import type { ParseKeys } from 'i18next';
import { useTranslation } from 'react-i18next';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { filterLibrary, refreshStaleFacets, setFacetOpen, useNavigatorStore } from '../../../store/useNavigatorStore';
import { Facet, FacetKind } from '../../../types/navigator';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { NavRow, NestedRows, ROW_SPACER, RowToggle, SectionBody, SectionHeader } from './NavigatorParts';
import { chipMenu } from './KeywordsSection';
import { choiceLabel } from '../../modals/SmartAlbumModal';

const FACETS: Array<{ kind: FacetKind; icon: React.ElementType; label: ParseKeys }> = [
  { kind: 'dates', icon: CalendarDays, label: 'library.navigator.facets.dates' },
  { kind: 'cameras', icon: Camera, label: 'library.navigator.facets.cameras' },
  { kind: 'lenses', icon: Aperture, label: 'library.navigator.facets.lenses' },
  { kind: 'places', icon: MapPin, label: 'library.navigator.facets.places' },
  { kind: 'types', icon: FileType, label: 'library.navigator.facets.types' },
];

interface FacetRowProps {
  facet: Facet;
  icon: React.ElementType;
  expanded: Set<string>;
  activeChips: string[];
  onToggle(key: string): void;
  onContextMenu(event: MouseEvent, facet: Facet): void;
}

function FacetRow({ facet, icon, expanded, activeChips, onToggle, onContextMenu }: FacetRowProps) {
  const children = facet.children ?? [];
  const isOpen = children.length > 0 && expanded.has(facet.query);
  return (
    <>
      <NavRow
        icon={icon}
        iconKey={facet.query}
        label={facet.label}
        count={facet.count}
        isSelected={activeChips.includes(facet.query)}
        onClick={(event) => filterLibrary(facet.query, event.ctrlKey || event.metaKey)}
        onContextMenu={(event) => onContextMenu(event, facet)}
        trailing={
          children.length > 0 ? <RowToggle isOpen={isOpen} onToggle={() => onToggle(facet.query)} /> : ROW_SPACER
        }
      />
      {children.length > 0 && (
        <NestedRows isOpen={isOpen}>
          {children.map((child) => (
            <FacetRow
              key={child.query}
              facet={child}
              icon={icon}
              expanded={expanded}
              activeChips={activeChips}
              onToggle={onToggle}
              onContextMenu={onContextMenu}
            />
          ))}
        </NestedRows>
      )}
    </>
  );
}

export default function BrowseBySection({ isOpen, onToggle }: { isOpen: boolean; onToggle(): void }) {
  const { t } = useTranslation();
  const facets = useNavigatorStore((state) => state.facets);
  const facetKinds = useNavigatorStore((state) => state.facetKinds);
  const openFacets = useNavigatorStore((state) => state.openFacets);
  const hasPhotos = useNavigatorStore((state) => (state.counts?.all ?? 0) > 0);
  const activeChips = useLibraryStore((state) => state.searchCriteria.tags);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const { showContextMenu } = useContextMenu();

  useEffect(() => {
    if (isOpen) refreshStaleFacets();
  }, [isOpen]);

  if (!hasPhotos) return null;

  const toggle = (key: string) => {
    const next = new Set(expanded);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    setExpanded(next);
  };

  const toggleKind = (kind: FacetKind) => setFacetOpen(kind, !openFacets.includes(kind));

  const handleFacetContextMenu = (event: MouseEvent, facet: Facet) => {
    event.preventDefault();
    event.stopPropagation();
    showContextMenu(event.clientX, event.clientY, chipMenu(t, facet.query, facet.label, activeChips));
  };

  return (
    <>
      <div>
        <SectionHeader title={t('library.navigator.sections.browseBy')} isOpen={isOpen} onToggle={onToggle} />
      </div>
      <SectionBody isOpen={isOpen}>
        {FACETS.filter(({ kind }) => facetKinds?.includes(kind)).map(({ kind, icon, label }) => {
          const isKindOpen = openFacets.includes(kind);
          return (
            <div key={kind}>
              <NavRow
                icon={icon}
                iconKey={kind}
                label={t(label)}
                onClick={() => toggleKind(kind)}
                trailing={<RowToggle isOpen={isKindOpen} onToggle={() => toggleKind(kind)} />}
              />
              <NestedRows isOpen={isKindOpen && !!facets[kind]}>
                {(facets[kind] ?? []).map((facet) => (
                  <FacetRow
                    key={facet.query}
                    facet={kind === 'types' ? { ...facet, label: choiceLabel(t, facet.label) } : facet}
                    icon={icon}
                    expanded={expanded}
                    activeChips={activeChips}
                    onToggle={toggle}
                    onContextMenu={handleFacetContextMenu}
                  />
                ))}
              </NestedRows>
            </div>
          );
        })}
      </SectionBody>
    </>
  );
}
