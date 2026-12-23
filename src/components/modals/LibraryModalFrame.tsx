import { ReactNode, useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import clsx from 'clsx';
import Text from '../ui/Text';
import { TextVariants } from '../../types/typography';
import { useModalGate } from '../../store/useUIStore';
import { modalRoot } from '../../utils/modalRoot';

interface LibraryModalFrameProps {
  children: ReactNode;
  footer?: ReactNode;
  isOpen: boolean;
  onClose(): void;
  title: string;
  widthClassName?: string;
}

export default function LibraryModalFrame({
  children,
  footer,
  isOpen,
  onClose,
  title,
  widthClassName = 'max-w-lg',
}: LibraryModalFrameProps) {
  const [isMounted, setIsMounted] = useState(false);
  const [show, setShow] = useState(false);
  useModalGate(isOpen, onClose);

  useEffect(() => {
    if (isOpen) {
      setIsMounted(true);
      const timer = setTimeout(() => setShow(true), 10);
      return () => clearTimeout(timer);
    }
    setShow(false);
    const timer = setTimeout(() => setIsMounted(false), 300);
    return () => clearTimeout(timer);
  }, [isOpen]);

  if (!isMounted) return null;

  return createPortal(
    <div
      aria-modal="true"
      className={clsx(
        'fixed inset-0 flex items-center justify-center z-50 bg-black/30 backdrop-blur-xs transition-opacity duration-300 ease-in-out',
        show ? 'opacity-100' : 'opacity-0',
      )}
      onClick={onClose}
      role="dialog"
    >
      <div
        className={clsx(
          'bg-surface rounded-lg shadow-xl p-6 w-full max-h-[85vh] flex flex-col text-text-primary transform transition-all duration-300 ease-out',
          widthClassName,
          show ? 'scale-100 opacity-100 translate-y-0' : 'scale-95 opacity-0 -translate-y-4',
        )}
        onClick={(e) => e.stopPropagation()}
      >
        <Text variant={TextVariants.title} className="mb-4 shrink-0">
          {title}
        </Text>
        <div className="min-h-0 overflow-y-auto custom-scrollbar -m-1 p-1">{children}</div>
        {footer && <div className="flex justify-end items-center gap-3 mt-6 shrink-0">{footer}</div>}
      </div>
    </div>,
    modalRoot(),
  );
}
