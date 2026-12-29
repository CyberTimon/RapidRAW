export type LibraryViewKind = 'all' | 'recentlyAdded' | 'recentlyEdited' | 'album';

export interface LibraryView {
  kind: LibraryViewKind;
  id?: string;
  days?: number;
}

export interface LibraryCounts {
  all: number;
  recentlyAdded: number;
  recentlyEdited: number;
  quick: number;
}

export type FacetKind = 'dates' | 'cameras' | 'lenses' | 'places' | 'types';

export interface Facet {
  label: string;
  query: string;
  count: number;
  children?: Facet[];
}
