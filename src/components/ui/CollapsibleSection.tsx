import { MouseEvent, ReactNode, useRef, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import clsx from 'clsx';
import Text from './Text';
import VisibilityToggle, { HIDDEN_CONTENT_CLASS } from './VisibilityToggle';
import { TextVariants, TextWeights } from '../../types/typography';
import { useCollapsibleHeight } from '../../hooks/useCollapsibleHeight';

interface CollapsibleSectionProps {
  actions?: ReactNode;
  canToggleVisibility?: boolean;
  children: ReactNode;
  isContentVisible: boolean;
  isOpen: boolean;
  onContextMenu?(event: MouseEvent): void;
  onToggle(): void;
  onToggleVisibility?(): void;
  title: string;
}

export default function CollapsibleSection({
  actions,
  canToggleVisibility = true,
  children,
  isContentVisible,
  isOpen,
  onContextMenu,
  onToggle,
  onToggleVisibility = () => {},
  title,
}: CollapsibleSectionProps) {
  const { contentRef, wrapperRef } = useCollapsibleHeight(isOpen);
  const [isHovering, setIsHovering] = useState(false);
  const hoverTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const handleMouseEnter = () => {
    if (!canToggleVisibility) {
      return;
    }
    hoverTimeoutRef.current = setTimeout(() => {
      setIsHovering(true);
    }, 250);
  };

  const handleMouseLeave = () => {
    if (hoverTimeoutRef.current) {
      clearTimeout(hoverTimeoutRef.current);
      hoverTimeoutRef.current = null;
    }
    setIsHovering(false);
  };

  return (
    <div className="bg-surface overflow-hidden shrink-0" onContextMenu={onContextMenu}>
      <div
        className="bg-bg-secondary border-b-2 border-surface w-full pl-4 pr-3 py-2 flex items-center justify-between text-left hover:bg-card-active transition-colors duration-200"
        onClick={onToggle}
        onMouseEnter={handleMouseEnter}
        onMouseLeave={handleMouseLeave}
      >
        <div className="flex items-center gap-2 min-w-0">
          <Text variant={TextVariants.title} weight={TextWeights.normal} className="truncate -m-5 p-5">
            {title}
          </Text>
          {canToggleVisibility && (
            <div className="w-6 h-6 flex items-center justify-center">
              <VisibilityToggle
                className={clsx(
                  'z-10',
                  isHovering || !isContentVisible ? 'opacity-100' : 'opacity-0 pointer-events-none',
                )}
                isVisible={isContentVisible}
                onToggle={onToggleVisibility}
              />
            </div>
          )}
        </div>
        {actions && (
          <div className="flex items-center ml-auto mr-2" onClick={(event) => event.stopPropagation()}>
            {actions}
          </div>
        )}
        <ChevronDown
          className={clsx('shrink-0 text-accent transition-transform duration-300', { 'rotate-180': isOpen })}
          size={20}
        />
      </div>
      <div ref={wrapperRef} className="overflow-hidden transition-all duration-300 ease-in-out">
        <div
          className={clsx(
            'px-4 pt-4 pb-8 transition-opacity duration-300',
            !isContentVisible && HIDDEN_CONTENT_CLASS,
          )}
          ref={contentRef}
        >
          {children}
        </div>
      </div>
    </div>
  );
}
