import { useEffect } from 'react';
import { motion, AnimatePresence } from 'framer-motion';
import clsx from 'clsx';
import { LucideIcon } from 'lucide-react';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useContextMenu } from '../../../context/ContextMenuContext';

export const useMenuDismiss = (
  containerRef: React.RefObject<HTMLElement | null>,
  isOpen: boolean,
  setOpen: (open: boolean) => void,
) => {
  useEffect(() => {
    if (!isOpen) return;
    const handleClickOutside = (e: MouseEvent) => {
      const target = e.target as Element;
      if (!containerRef.current?.contains(target) && !target.closest?.('[role="menu"]')) setOpen(false);
    };
    document.addEventListener('mousedown', handleClickOutside);
    return () => document.removeEventListener('mousedown', handleClickOutside);
  }, [containerRef, isOpen, setOpen]);
};

interface ToolbarMenuProps {
  children: React.ReactNode;
  className?: string;
  isOpen: boolean;
}

export function ToolbarMenu({ children, className = 'w-64', isOpen }: ToolbarMenuProps) {
  const { hideContextMenu, menuState } = useContextMenu();
  return (
    <AnimatePresence>
      {isOpen && (
        <motion.div
          className={clsx('absolute top-full right-0 mt-3 origin-top-right z-50', className)}
          initial={{ opacity: 0, scale: 0.95 }}
          animate={{ opacity: 1, scale: 1 }}
          exit={{ opacity: 0, scale: 0.95 }}
          transition={{ duration: 0.1, ease: 'easeOut' }}
        >
          <div
            className="bg-surface/90 backdrop-blur-md rounded-lg shadow-xl py-3 flex flex-col gap-1 max-h-[calc(100vh-5rem)]"
            role="menu"
            onMouseDown={() => menuState.isVisible && hideContextMenu()}
          >
            {children}
          </div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

interface ToolbarMenuSectionProps {
  action?: React.ReactNode;
  children?: React.ReactNode;
  className?: string;
  title: string;
}

export function ToolbarMenuSection({ action, children, className, title }: ToolbarMenuSectionProps) {
  return (
    <div className={clsx('flex flex-col min-h-0', className)}>
      <Text
        as="div"
        variant={TextVariants.small}
        weight={TextWeights.semibold}
        className="px-4 h-8 shrink-0 flex items-center justify-between gap-2 uppercase"
      >
        {title}
        {action}
      </Text>
      <div className="max-h-80 min-h-0 overflow-y-auto custom-scrollbar flex flex-col px-1">{children}</div>
    </div>
  );
}

interface ToolbarMenuItemProps {
  detail?: React.ReactNode;
  icon?: LucideIcon;
  isDimmed?: boolean;
  isSelected: boolean;
  label: string;
  onClick?(): void;
  onContextMenu?(e: React.MouseEvent<HTMLButtonElement>): void;
  onMouseEnter?(): void;
  onKeyDown(e: React.KeyboardEvent<HTMLButtonElement>): void;
  tooltip?: string;
  wrap?: boolean;
}

export function ToolbarMenuItem({
  detail,
  icon: Icon,
  isDimmed,
  isSelected,
  label,
  onClick,
  onContextMenu,
  onMouseEnter,
  onKeyDown,
  tooltip,
  wrap,
}: ToolbarMenuItemProps) {
  const textColor = isSelected ? TextColors.button : isDimmed ? TextColors.secondary : TextColors.primary;
  const textWeight = isSelected ? TextWeights.medium : TextWeights.normal;

  return (
    <button
      role="menuitemradio"
      aria-checked={isSelected}
      data-active={isSelected}
      className={clsx(
        'mx-1 my-0.5 px-3 py-1.5 rounded-md flex items-center gap-3 text-left',
        isSelected
          ? 'bg-accent'
          : isDimmed
            ? 'opacity-50 hover:bg-menu-hover hover:opacity-100'
            : 'hover:bg-menu-hover',
      )}
      onClick={onClick}
      onContextMenu={onContextMenu}
      onMouseEnter={onMouseEnter}
      onKeyDown={onKeyDown}
      data-tooltip={tooltip}
    >
      {Icon && <Icon size={16} className={clsx('shrink-0', isSelected ? 'text-button-text' : 'text-text-secondary')} />}
      <Text
        as="span"
        color={textColor}
        weight={textWeight}
        className={clsx('flex-1', wrap ? 'line-clamp-2 wrap-break-word' : 'truncate')}
      >
        {label}
      </Text>
      {detail !== undefined && (
        <Text
          as="span"
          variant={TextVariants.small}
          color={textColor}
          weight={textWeight}
          className="opacity-50 shrink-0"
        >
          {detail}
        </Text>
      )}
    </button>
  );
}
