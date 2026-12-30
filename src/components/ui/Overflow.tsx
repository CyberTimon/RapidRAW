import {
  createContext,
  useCallback,
  useContext,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ElementType,
  type MouseEvent,
  type ReactNode,
  type RefObject,
} from 'react';
import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import { Check, Ellipsis } from 'lucide-react';
import { useContextMenu } from '../../context/ContextMenuContext';
import { OPTION_SEPARATOR, Option } from '../../types/ui';
import type { ShortcutAction } from '../../utils/keyboardUtils';

const REGION = 'data-overflow-region';
const FLEX = 'data-overflow-flex';
const TOLERANCE = 1;

interface Entry {
  element: HTMLElement | null;
  priority: number;
  width: number;
  menu?(): Array<Option>;
}

interface OverflowState {
  hidden: ReadonlySet<string>;
  entries: Map<string, Entry>;
  more: RefObject<HTMLButtonElement | null>;
  refit(): void;
  room(width: number, priority: number): boolean;
  listing: boolean;
}

export const regionProps = { [REGION]: '' };
export const flexProps = { [FLEX]: '' };

const OverflowContext = createContext<OverflowState | null>(null);

const flexItems = (element: Element): Array<Element> =>
  [...element.children].flatMap((child) => {
    const display = getComputedStyle(child).display;
    if (display === 'contents') return flexItems(child);
    return display === 'none' ? [] : [child];
  });

const spanOf = (element: Element) => {
  const rects = flexItems(element).map((child) => child.getBoundingClientRect());
  return rects.length > 0
    ? Math.max(...rects.map((rect) => rect.right)) - Math.min(...rects.map((rect) => rect.left))
    : 0;
};

const contentWidth = (element: HTMLElement) => {
  const style = getComputedStyle(element);
  return element.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
};

const minWidthOf = (element: HTMLElement) => parseFloat(getComputedStyle(element).minWidth) || 0;

const outerWidth = (element: HTMLElement) =>
  (element.hasAttribute(FLEX) ? minWidthOf(element) : element.getBoundingClientRect().width) +
  (element.parentElement ? parseFloat(getComputedStyle(element.parentElement).columnGap) || 0 : 0);

const slackOf = (root: HTMLElement) =>
  [...root.querySelectorAll<HTMLElement>(`[${REGION}]`)].reduce(
    (free, region) => free + contentWidth(region) - spanOf(region),
    0,
  ) +
  [...root.querySelectorAll<HTMLElement>(`[${FLEX}]`)]
    .filter((element) => element.getClientRects().length > 0)
    .reduce((free, element) => free + element.getBoundingClientRect().width - minWidthOf(element), 0);

const listed = (entry: Entry | undefined) => (entry?.menu?.().length ?? 0) > 0;

const listsAny = (entries: Map<string, Entry>, ids: Iterable<string>) => [...ids].some((id) => listed(entries.get(id)));

const byPriority = (entries: Map<string, Entry>, ids: Array<string>, pick: (a: number, b: number) => boolean) =>
  ids.reduce<string | null>(
    (best, id) => (best === null || pick(entries.get(id)!.priority, entries.get(best)!.priority) ? id : best),
    null,
  );

export const actionOption = ({
  icon,
  label,
  onClick,
  shortcut,
  isActive = false,
  disabled = false,
}: {
  icon: ElementType;
  label: string;
  onClick(): void;
  shortcut?: ShortcutAction;
  isActive?: boolean;
  disabled?: boolean;
}): Option => ({ icon: isActive ? Check : icon, label, onClick, shortcut, disabled });

export function OverflowBar({
  className,
  children,
  onDoubleClick,
}: {
  className?: string;
  children: ReactNode;
  onDoubleClick?: (event: MouseEvent<HTMLDivElement>) => void;
}) {
  const root = useRef<HTMLDivElement>(null);
  const more = useRef<HTMLButtonElement>(null);
  const moreWidth = useRef(0);
  const overshoot = useRef(new Map<string, number>());
  const revealed = useRef<string | null>(null);
  const [entries] = useState(() => new Map<string, Entry>());
  const [hidden, setHidden] = useState<ReadonlySet<string>>(() => new Set());
  const [pass, setPass] = useState(0);
  const refit = useCallback(() => setPass((value) => value + 1), []);

  const room = useCallback(
    (width: number, priority: number, revealing?: string) => {
      const element = root.current;
      if (!element) return false;
      const yielding = [...entries.keys()].filter((id) => !hidden.has(id) && entries.get(id)!.priority < priority);
      const freeing = yielding.reduce((sum, id) => sum + entries.get(id)!.width, 0);
      const after = [...[...hidden].filter((id) => id !== revealing), ...yielding];
      const opening =
        (listsAny(entries, after) ? moreWidth.current : 0) - (listsAny(entries, hidden) ? moreWidth.current : 0);
      return slackOf(element) + freeing - opening - width >= TOLERANCE;
    },
    [entries, hidden],
  );

  useLayoutEffect(() => {
    const element = root.current;
    if (!element || element.getClientRects().length === 0) return;
    const bounced = revealed.current;
    revealed.current = null;
    [...overshoot.current.keys()].filter((id) => !entries.has(id)).forEach((id) => overshoot.current.delete(id));
    if ([...hidden].some((id) => !entries.has(id))) {
      setHidden(new Set([...hidden].filter((id) => entries.has(id))));
      return;
    }
    entries.forEach((entry, id) => {
      if (!hidden.has(id) && entry.element) entry.width = outerWidth(entry.element);
    });
    if (more.current) moreWidth.current = outerWidth(more.current);
    const ids = [...entries.keys()];
    const excess = spanOf(element) - contentWidth(element);
    if (excess > TOLERANCE) {
      const victim = byPriority(
        entries,
        ids.filter((id) => !hidden.has(id) && entries.get(id)!.width > 0),
        (a, b) => a < b,
      );
      if (!victim) return;
      if (victim === bounced) overshoot.current.set(victim, excess);
      setHidden(new Set([...hidden, victim]));
      return;
    }
    const next = ids
      .filter((id) => hidden.has(id))
      .sort((a, b) => entries.get(b)!.priority - entries.get(a)!.priority || ids.indexOf(b) - ids.indexOf(a))
      .find((id) => room(entries.get(id)!.width + (overshoot.current.get(id) ?? 0), entries.get(id)!.priority, id));
    if (!next) return;
    overshoot.current.delete(next);
    revealed.current = next;
    setHidden(new Set([...hidden].filter((id) => id !== next)));
  }, [entries, hidden, pass, room]);

  useLayoutEffect(() => {
    const element = root.current;
    if (!element) return;
    const observer = new ResizeObserver(refit);
    observer.observe(element);
    element.querySelectorAll(`[${REGION}], [${REGION}] > *`).forEach((child) => observer.observe(child));
    return () => observer.disconnect();
  }, [hidden, refit]);

  const state = useMemo(
    () => ({ hidden, entries, more, refit, room, listing: listsAny(entries, hidden) }),
    [hidden, entries, refit, room],
  );

  return (
    <OverflowContext.Provider value={state}>
      <div ref={root} className={clsx('overflow-hidden', className)} onDoubleClick={onDoubleClick}>
        {children}
      </div>
    </OverflowContext.Provider>
  );
}

interface ItemOptions {
  priority: number;
  menu?(): Array<Option>;
  flexible?: boolean;
  active?: boolean;
}

export const useOverflowRoom = () => useContext(OverflowContext)?.room ?? (() => true);

export function useOverflowItem({ priority, menu, flexible = false, active = true }: ItemOptions) {
  const overflow = useContext(OverflowContext);
  const id = useId();
  const ref = useRef<HTMLDivElement>(null);
  const entries = overflow?.entries;
  const refit = overflow?.refit;

  useLayoutEffect(() => {
    if (!entries || !active) return;
    const entry = entries.get(id);
    entries.set(id, { width: entry?.width ?? 0, element: ref.current, priority, menu });
  });

  useLayoutEffect(() => {
    if (!entries || !refit || !active) return;
    refit();
    return () => {
      entries.delete(id);
      refit();
    };
  }, [entries, refit, id, active]);

  return { ref, hidden: active && !!overflow?.hidden.has(id), flexProps: flexible ? flexProps : {} };
}

export function OverflowItem({
  className,
  children,
  ...options
}: ItemOptions & { className?: string; children: ReactNode }) {
  const item = useOverflowItem(options);
  return (
    <div
      ref={item.ref}
      {...item.flexProps}
      className={clsx('flex items-center', !options.flexible && 'shrink-0', item.hidden && 'hidden', className)}
    >
      {children}
    </div>
  );
}

export function OverflowMore({ className, iconSize = 16 }: { className?: string; iconSize?: number }) {
  const { t } = useTranslation();
  const { showMenuAt } = useContextMenu();
  const overflow = useContext(OverflowContext);
  if (!overflow?.listing) return null;

  const open = (event: MouseEvent<HTMLButtonElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    const shown = [...overflow.entries.entries()]
      .filter(([id, entry]) => overflow.hidden.has(id) && entry.element)
      .map(([, entry]) => entry)
      .sort((a, b) => (a.element!.compareDocumentPosition(b.element!) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
    const options: Array<Option> = [];
    let region: Element | null = null;
    shown.forEach((entry) => {
      const items = entry.menu?.() ?? [];
      if (items.length === 0) return;
      const current = entry.element!.closest(`[${REGION}]`);
      if (options.length > 0 && current !== region) options.push({ type: OPTION_SEPARATOR });
      region = current;
      options.push(...items);
    });
    showMenuAt(rect, options);
  };

  return (
    <button
      ref={overflow.more}
      type="button"
      className={clsx(
        'shrink-0 flex items-center justify-center rounded-md text-text-secondary hover:bg-surface hover:text-text-primary transition-colors',
        className,
      )}
      onMouseDown={(event) => event.preventDefault()}
      onClick={open}
      data-tooltip={t('ui.toolbar.more')}
      aria-label={t('ui.toolbar.more')}
    >
      <Ellipsis size={iconSize} />
    </button>
  );
}
