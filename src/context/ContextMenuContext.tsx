import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, FC } from 'react';
import { createPortal } from 'react-dom';
import { AnimatePresence, motion } from 'framer-motion';
import { ChevronRight } from 'lucide-react';
import { Option as AppOption, OPTION_INFO, OPTION_SEPARATOR } from '../types/ui';
import clsx from 'clsx';
import Shortcut from '../components/ui/Shortcut';
import { useShortcut } from '../hooks/useShortcuts';

interface ContextMenuProviderProps {
  children: any;
}

interface Option extends AppOption {
  customComponent?: FC<any>;
  customProps?: any;
}

interface MenuItemProps {
  hideContextMenu(): void;
  path: number[];
  option: Option;
  iconSlot: boolean;
}

const hasIcons = (options: Array<Option>) => options.some((option) => option.icon);

const customOf = (options: Array<Option>) => (options.length === 1 && options[0].customComponent ? options[0] : null);

const MENU_GAP = 4;
const VIEWPORT_MARGIN = 10;

export type MenuPlacement = 'below-start' | 'above-center';

interface MenuAnchor {
  rect: DOMRect;
  placement: MenuPlacement;
}

const clamp = (value: number, min: number, max: number) => Math.min(Math.max(value, min), Math.max(min, max));

const anchoredPosition = ({ rect, placement }: MenuAnchor, width: number, height: number) => {
  const below = rect.bottom + MENU_GAP;
  const above = rect.top - height - MENU_GAP;
  const fitsBelow = below + height <= window.innerHeight - VIEWPORT_MARGIN;
  const fitsAbove = above >= VIEWPORT_MARGIN;
  const onTop = placement === 'above-center' ? fitsAbove || !fitsBelow : !fitsBelow && fitsAbove;
  const left = placement === 'above-center' ? rect.left + rect.width / 2 - width / 2 : rect.left;
  return {
    left: clamp(left, VIEWPORT_MARGIN, window.innerWidth - width - VIEWPORT_MARGIN),
    top: onTop ? above : below,
    origin: `${placement === 'above-center' ? 'center' : 'left'} ${onTop ? 'bottom' : 'top'}`,
  };
};

interface SubMenuProps {
  cancelCloseSubmenu(): void;
  closeSubmenu(path: number[]): void;
  hideContextMenu(): void;
  options: Array<Option>;
  parentRef: any;
  parentPath: number[];
}

const ContextMenuContext = createContext('dark');

export const useContextMenu = (): any => {
  return useContext(ContextMenuContext);
};

function SubMenu({ cancelCloseSubmenu, closeSubmenu, hideContextMenu, options, parentRef, parentPath }: SubMenuProps) {
  const menuRef = useRef<HTMLDivElement | null>(null);
  const [style, setStyle] = useState<any>({ opacity: 0 });
  const [safeAreaPath, setSafeAreaPath] = useState<string | null>(null);
  const [menuHeight, setMenuHeight] = useState(0);

  const customOption = customOf(options);
  const CustomComponent = customOption?.customComponent;
  const isInteractiveSubmenu = Boolean(customOption);

  useEffect(() => {
    if (!menuRef.current) {
      return;
    }
    const resizeObserver = new ResizeObserver(([entry]) => setMenuHeight(entry.contentRect.height));
    resizeObserver.observe(menuRef.current);
    return () => resizeObserver.disconnect();
  }, []);

  useLayoutEffect(() => {
    if (parentRef?.current && menuRef?.current) {
      const parentRect = parentRef.current.getBoundingClientRect();
      const menuEl = menuRef.current;

      const subMenuWidth = menuEl?.offsetWidth || 256;
      const subMenuHeight = menuEl?.offsetHeight || 100;

      if (subMenuWidth === 0 || subMenuHeight === 0) {
        return;
      }

      let top = parentRect.top;
      let left = parentRect.right - 4;

      if (left + subMenuWidth > window.innerWidth) {
        left = parentRect.left - subMenuWidth + 4;
      }
      if (left < 0) {
        left = 5;
      }

      if (top + subMenuHeight > window.innerHeight) {
        top = window.innerHeight - subMenuHeight - 5;
      }
      if (top < 0) {
        top = 5;
      }

      setStyle({ top: `${top}px`, left: `${left}px`, opacity: 1 });

      const isRightSide = left >= parentRect.right - 10;
      let path: string;

      if (isRightSide) {
        path = `
          M ${parentRect.right} ${parentRect.top}
          L ${left} ${top}
          L ${left} ${top + subMenuHeight}
          L ${parentRect.right} ${parentRect.bottom}
          Z
        `;
      } else {
        path = `
          M ${parentRect.left} ${parentRect.top}
          L ${left + subMenuWidth} ${top}
          L ${left + subMenuWidth} ${top + subMenuHeight}
          L ${parentRect.left} ${parentRect.bottom}
          Z
        `;
      }
      setSafeAreaPath(path);
    }
  }, [parentRef, options, menuHeight]);

  const iconSlot = hasIcons(options);

  const menuMarkup = (
    <>
      {safeAreaPath && (
        <svg
          className="fixed top-0 left-0 w-full h-full pointer-events-none z-100"
          style={{ width: '100vw', height: '100vh' }}
        >
          <path
            d={safeAreaPath}
            fill="transparent"
            className="pointer-events-auto cursor-default"
            onMouseEnter={cancelCloseSubmenu}
          />
        </svg>
      )}

      <motion.div
        animate={{ opacity: 1, scale: 1 }}
        className="fixed z-101"
        exit={{ opacity: 0, scale: 0.95 }}
        initial={{ opacity: 0, scale: 0.95 }}
        onContextMenu={(e: any) => e.preventDefault()}
        onMouseEnter={cancelCloseSubmenu}
        onMouseLeave={() => {
          if (!isInteractiveSubmenu) {
            closeSubmenu(parentPath);
          }
        }}
        ref={menuRef}
        style={style}
        transition={{ duration: 0.1, ease: 'easeOut' }}
      >
        <div
          className={clsx(
            'backdrop-blur-md rounded-lg shadow-xl',
            !CustomComponent && 'bg-surface/95 p-2 w-max min-w-56 max-w-72',
          )}
          role="menu"
        >
          {CustomComponent && customOption ? (
            <CustomComponent {...customOption.customProps} hideContextMenu={hideContextMenu} />
          ) : (
            options.map((option: any, index: number) => (
              <MenuItem
                hideContextMenu={hideContextMenu}
                key={index}
                option={option}
                path={[...parentPath, index]}
                iconSlot={iconSlot}
              />
            ))
          )}
        </div>
      </motion.div>
    </>
  );

  return createPortal(menuMarkup, document.body);
}

function MenuItem({ option, path, hideContextMenu, iconSlot }: MenuItemProps) {
  const { activeSubmenu, openSubmenu, closeSubmenu, cancelCloseSubmenu } = useContextMenu();
  const itemRef = useRef(null);
  const hoverTimeoutRef = useRef<any>(null);
  const hasInteractiveSubmenu = Boolean(option.submenu?.length === 1 && option.submenu[0].customComponent);
  const shortcut = useShortcut(option.submenu ? null : option.shortcut);

  const isSubmenuOpen =
    option.submenu &&
    activeSubmenu &&
    activeSubmenu.length >= path.length &&
    path.every((val, i) => val === activeSubmenu[i]);

  const handleMouseEnter = () => {
    cancelCloseSubmenu();
    hoverTimeoutRef.current = setTimeout(() => {
      if (option.disabled) {
        const parentPath = path.slice(0, -1);
        openSubmenu(parentPath.length > 0 ? parentPath : null);
        return;
      }
      if (option.submenu) {
        openSubmenu(path);
      } else {
        const parentPath = path.slice(0, -1);
        openSubmenu(parentPath.length > 0 ? parentPath : null);
      }
    }, 150);
  };

  const handleMouseLeave = () => {
    if (hoverTimeoutRef.current) {
      clearTimeout(hoverTimeoutRef.current);
    }

    if (option.submenu && !option.disabled && !hasInteractiveSubmenu) {
      closeSubmenu(path);
    }
  };

  if (option.type === OPTION_SEPARATOR) {
    return <div className="h-px bg-text-secondary/20 my-1 mx-2" />;
  }
  if (option.type === OPTION_INFO) {
    return (
      <div
        className="px-3 py-1 text-xs leading-4 text-text-secondary break-words whitespace-pre-line max-w-72"
        role="presentation"
      >
        {option.label}
      </div>
    );
  }

  return (
    <div onMouseEnter={handleMouseEnter} onMouseLeave={handleMouseLeave} className="relative">
      <button
        className={`
          w-full text-left px-3 py-2 text-sm rounded-md flex items-center gap-3 justify-between
          transition-colors duration-150
          ${option.isDestructive ? 'text-red-400 hover:bg-red-500/20' : 'text-text-primary hover:bg-menu-hover'}
          ${option.disabled ? 'text-text-secondary bg-transparent cursor-not-allowed' : ''}
        `}
        disabled={option.disabled}
        onClick={() => {
          if (!option.disabled && !option.submenu && option.onClick) {
            option.onClick();
            hideContextMenu();
          }
          if (!option.disabled && option.submenu && hasInteractiveSubmenu) {
            openSubmenu(path);
          }
        }}
        onMouseDown={(event) => {
          if (event.button !== 2) return;
          event.preventDefault();
          event.stopPropagation();
          if (!option.disabled && !option.submenu && option.onRightClick) {
            option.onRightClick();
            hideContextMenu();
          }
        }}
        ref={itemRef}
        role="menuitem"
        aria-keyshortcuts={shortcut['aria-keyshortcuts']}
        data-tooltip={option.tooltip}
      >
        <div className="flex items-center gap-3">
          {option.color && <div className="w-3 h-3 rounded-full" style={{ backgroundColor: option.color }}></div>}
          {option.icon ? <option.icon size={16} /> : iconSlot && !option.color && <span className="w-4 shrink-0" />}
          <span>{option.label}</span>
        </div>
        <Shortcut keys={shortcut['data-shortcut']} className="ms-3" />
        {option.submenu && <ChevronRight className="shrink-0" size={16} />}
      </button>

      <AnimatePresence>
        {isSubmenuOpen && (
          <SubMenu
            cancelCloseSubmenu={cancelCloseSubmenu}
            closeSubmenu={closeSubmenu}
            hideContextMenu={hideContextMenu}
            options={option.submenu}
            parentRef={itemRef}
            parentPath={path}
          />
        )}
      </AnimatePresence>
    </div>
  );
}

function ContextMenu() {
  const { menuState, hideContextMenu, menuRef, menuId } = useContextMenu();
  const { isVisible, x, y, options, anchor } = menuState;
  const iconSlot = hasIcons(options);
  const customOption = customOf(options);
  const CustomComponent = customOption?.customComponent;
  const [anchored, setAnchored] = useState<{ id: number; left: number; top: number; origin: string } | null>(null);

  useLayoutEffect(() => {
    const element = menuRef.current;
    if (!isVisible || !anchor || !element) return;
    setAnchored({ id: menuId, ...anchoredPosition(anchor, element.offsetWidth, element.offsetHeight) });
  }, [isVisible, anchor, menuId, menuRef, options]);

  const placed = anchor && anchored?.id === menuId ? anchored : null;
  const style = anchor
    ? placed
      ? { top: placed.top, left: placed.left, transformOrigin: placed.origin }
      : { top: 0, left: 0, visibility: 'hidden' as const }
    : { top: y, left: x };

  return (
    <AnimatePresence>
      {isVisible && (
        <motion.div
          animate={{ opacity: 1, scale: 1 }}
          className="fixed z-50"
          exit={{ opacity: 0, scale: 0.95 }}
          initial={{ opacity: 0, scale: 0.95 }}
          key={menuId}
          onContextMenu={(e: any) => e.preventDefault()}
          ref={menuRef}
          style={style}
          transition={{ duration: 0.1, ease: 'easeOut' }}
        >
          <div
            className={clsx(
              'backdrop-blur-md rounded-lg shadow-xl',
              !CustomComponent && 'bg-surface/95 p-2 w-max min-w-64 max-w-80',
            )}
            role="menu"
          >
            {CustomComponent && customOption ? (
              <CustomComponent {...customOption.customProps} hideContextMenu={hideContextMenu} />
            ) : (
              options.map((option: any, index: number) => (
                <MenuItem
                  hideContextMenu={hideContextMenu}
                  key={index}
                  option={option}
                  path={[index]}
                  iconSlot={iconSlot}
                />
              ))
            )}
          </div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

export function ContextMenuProvider({ children }: ContextMenuProviderProps) {
  const [menuState, setMenuState] = useState<any>({ isVisible: false, x: 0, y: 0, options: [] });
  const [activeSubmenu, setActiveSubmenu] = useState<number[] | null>(null);
  const [menuId, setMenuId] = useState<number>(0);
  const menuRef = useRef<any>(null);
  const submenuTimeoutRef = useRef<any>(null);
  const menuRequestIdRef = useRef(0);

  const showContextMenu = useCallback((x: number, y: number, options: Array<Option>) => {
    const menuWidth = 320;
    const menuHeight =
      options.reduce(
        (acc: number, opt: Option) => acc + (opt.type === OPTION_SEPARATOR ? 9 : opt.type === OPTION_INFO ? 26 : 40),
        0,
      ) + 16;
    const adjustedX = x + menuWidth > window.innerWidth ? window.innerWidth - menuWidth - 10 : x;
    const adjustedY = y + menuHeight > window.innerHeight ? window.innerHeight - menuHeight - 10 : y;

    const requestId = ++menuRequestIdRef.current;
    setMenuState({ isVisible: true, x: adjustedX, y: adjustedY, options, requestId });
    setMenuId((id) => id + 1);
    setActiveSubmenu(null);
  }, []);

  const showMenuAt = useCallback((rect: DOMRect, options: Array<Option>, placement: MenuPlacement = 'below-start') => {
    const requestId = ++menuRequestIdRef.current;
    setMenuState({ isVisible: true, x: 0, y: 0, options, anchor: { rect, placement }, requestId });
    setMenuId((id) => id + 1);
    setActiveSubmenu(null);
    return requestId;
  }, []);

  const updateMenuOptions = useCallback((requestId: number, options: Array<Option>) => {
    setMenuState((prev: any) => (prev.isVisible && prev.requestId === requestId ? { ...prev, options } : prev));
  }, []);

  const hideContextMenu = useCallback(() => {
    setMenuState((prev: any) => ({ ...prev, isVisible: false }));
    setActiveSubmenu(null);
  }, []);

  const openSubmenu = useCallback((path: number[] | null) => {
    clearTimeout(submenuTimeoutRef.current);
    setActiveSubmenu(path);
  }, []);

  const closeSubmenu = useCallback((path: number[]) => {
    submenuTimeoutRef.current = setTimeout(() => {
      setActiveSubmenu((currentActivePath) => {
        if (currentActivePath && currentActivePath.join('-').startsWith(path.join('-'))) {
          const parentPath = path.slice(0, -1);
          return parentPath.length > 0 ? parentPath : null;
        }
        return currentActivePath;
      });
    }, 200);
  }, []);

  const cancelCloseSubmenu = useCallback(() => {
    clearTimeout(submenuTimeoutRef.current);
  }, []);

  useEffect(() => {
    const isInsideMenu = (target: EventTarget | null) => {
      if (!(target instanceof Node)) return false;
      const menuElements = document.querySelectorAll('[role="menu"]');
      for (const menuEl of menuElements) {
        if (menuEl.contains(target)) {
          return true;
        }
      }
      return false;
    };

    const handleClickOutside = (event: MouseEvent) => {
      if (!isInsideMenu(event.target)) {
        hideContextMenu();
      }
    };

    const handleScroll = (event: Event) => {
      if (!isInsideMenu(event.target)) {
        hideContextMenu();
      }
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        hideContextMenu();
      }
    };

    if (menuState.isVisible) {
      document.addEventListener('mousedown', handleClickOutside);
      window.addEventListener('scroll', handleScroll, true);
      document.addEventListener('keydown', handleKeyDown);
    }

    return () => {
      document.removeEventListener('mousedown', handleClickOutside);
      window.removeEventListener('scroll', handleScroll, true);
      document.removeEventListener('keydown', handleKeyDown);
    };
  }, [menuState.isVisible, hideContextMenu]);

  const value: any = {
    activeSubmenu,
    cancelCloseSubmenu,
    closeSubmenu,
    hideContextMenu,
    menuId,
    menuRef,
    menuState,
    openSubmenu,
    showContextMenu,
    showMenuAt,
    updateMenuOptions,
  };

  return (
    <ContextMenuContext.Provider value={value}>
      {children}
      <ContextMenu />
    </ContextMenuContext.Provider>
  );
}
