import {
  Briefcase,
  Camera,
  Car,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Heart,
  Map,
  Mountain,
  Plane,
  Plus,
  Star,
  Sun,
  User,
  Users,
} from 'lucide-react';
import clsx from 'clsx';
import { AnimatePresence, motion } from 'framer-motion';
import { createContext, useContext, type MouseEvent, type ReactNode } from 'react';
import { useDroppable, type Active } from '@dnd-kit/core';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useShortcut } from '../../../hooks/useShortcuts';
import type { ShortcutAction } from '../../../utils/keyboardUtils';
import type { NavigatorDropData } from './navigatorDrag';

export const ALBUM_ICONS: Record<string, React.ElementType> = {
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

export const CountsVisible = createContext(true);

export interface SectionDrop {
  id: string;
  data: NavigatorDropData;
  accepts(active: Active | null): boolean;
}

export function SectionHeader({
  title,
  isOpen,
  onToggle,
  action,
  drop,
  disabled = false,
}: {
  title: string;
  isOpen: boolean;
  onToggle: () => void;
  action?: ReactNode;
  drop?: SectionDrop;
  disabled?: boolean;
}) {
  const { setNodeRef, isOver, active } = useDroppable({
    id: drop?.id ?? `section-${title}`,
    data: drop?.data,
    disabled: !drop || disabled,
  });
  const isDropTarget = !!drop && isOver && drop.accepts(active);

  return (
    <div
      ref={setNodeRef}
      className={clsx(
        'flex items-center justify-between w-full px-1 py-1.5 cursor-pointer group rounded-md transition-colors',
        isDropTarget ? 'bg-accent/20' : 'hover:bg-surface/30',
      )}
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

export function SectionAction({
  label,
  onClick,
  shortcut,
}: {
  label: string;
  onClick(event: MouseEvent<HTMLButtonElement>): void;
  shortcut?: ShortcutAction;
}) {
  const shortcutProps = useShortcut(shortcut);
  return (
    <button
      className="p-0.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-surface transition opacity-0 group-hover/sources:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:opacity-100"
      onClick={(e) => {
        e.stopPropagation();
        onClick(e);
      }}
      data-tooltip={label}
      aria-label={label}
      {...shortcutProps}
    >
      <Plus size={14} />
    </button>
  );
}

export function SectionBody({
  isOpen,
  children,
  onContextMenu,
  bottomPadding = true,
}: {
  isOpen: boolean;
  children: ReactNode;
  onContextMenu?(event: MouseEvent): void;
  bottomPadding?: boolean;
}) {
  return (
    <AnimatePresence initial={false}>
      {isOpen && (
        <motion.div
          initial={{ height: 0, opacity: 0 }}
          animate={{ height: 'auto', opacity: 1 }}
          exit={{ height: 0, opacity: 0 }}
          transition={{ duration: 0.2, ease: 'easeInOut' }}
          className="overflow-hidden"
          onContextMenu={onContextMenu}
        >
          <div className={clsx('pt-1', bottomPadding && 'pb-2')}>{children}</div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

export const rowClassName = (isSelected: boolean, isDropTarget: boolean) =>
  clsx('flex items-center gap-2 p-1.5 rounded-md transition-colors cursor-pointer', {
    'bg-surface': isSelected && !isDropTarget,
    'hover:bg-card-active': !isSelected && !isDropTarget,
    'bg-accent/20': isDropTarget,
  });

export function RowIcon({ icon: Icon, iconKey }: { icon: React.ElementType; iconKey: string }) {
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

function RowCount({ count }: { count: number | undefined }) {
  const isVisible = useContext(CountsVisible);
  if (typeof count !== 'number' || count <= 0) return null;
  return (
    <Text
      as="span"
      variant={TextVariants.small}
      color={TextColors.secondary}
      className={clsx(
        'ml-auto min-w-8 shrink-0 text-right tabular-nums transition-opacity ease-in-out duration-300',
        isVisible ? 'opacity-100' : 'opacity-0',
      )}
    >
      {count}
    </Text>
  );
}

export function RowToggle({ isOpen, onToggle }: { isOpen: boolean; onToggle(): void }) {
  return (
    <div
      className="text-text-secondary p-0.5 rounded-sm hover:bg-surface/50"
      onClick={(e) => {
        e.stopPropagation();
        onToggle();
      }}
    >
      {isOpen ? <ChevronUp size={16} /> : <ChevronDown size={16} />}
    </div>
  );
}

export const ROW_SPACER = <div className="w-5 h-5 shrink-0" aria-hidden="true" />;

export function NestedRows({ isOpen, children }: { isOpen: boolean; children: ReactNode }) {
  return (
    <AnimatePresence initial={false}>
      {isOpen && (
        <motion.div
          initial={{ height: 0, opacity: 0 }}
          animate={{ height: 'auto', opacity: 1 }}
          exit={{ height: 0, opacity: 0 }}
          transition={{ duration: 0.2, ease: 'easeInOut' }}
          className="pl-1 border-l-[1.5px] border-border-color/50 ml-3.75 overflow-hidden"
        >
          <div className="py-1">{children}</div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

export function NavRow({
  icon,
  iconKey,
  label,
  count,
  isSelected = false,
  isDropTarget = false,
  tooltip,
  trailing,
  labelClassName,
  navId,
  rowRef,
  onClick,
  onContextMenu,
  dragProps,
}: {
  icon: React.ElementType;
  iconKey: string;
  label: ReactNode;
  count?: number;
  isSelected?: boolean;
  isDropTarget?: boolean;
  tooltip?: string;
  trailing?: ReactNode;
  labelClassName?: string;
  navId?: string;
  rowRef?(element: HTMLElement | null): void;
  onClick?(event: MouseEvent): void;
  onContextMenu?(event: MouseEvent): void;
  dragProps?: Record<string, unknown>;
}) {
  return (
    <Text as="div" color={TextColors.primary} weight={TextWeights.medium}>
      <div
        ref={rowRef}
        className={rowClassName(isSelected, isDropTarget)}
        data-nav-id={navId}
        onClick={onClick}
        onContextMenu={onContextMenu}
        data-tooltip={tooltip}
        {...dragProps}
      >
        <div className="relative w-5 h-5 flex items-center justify-center p-0.5 rounded-sm text-text-secondary shrink-0">
          <RowIcon icon={icon} iconKey={iconKey} />
        </div>
        <span className={clsx('min-w-0 flex-1 select-none', labelClassName)}>
          <span className="block truncate">{label}</span>
        </span>
        <RowCount count={count} />
        {trailing ?? ROW_SPACER}
      </div>
    </Text>
  );
}
