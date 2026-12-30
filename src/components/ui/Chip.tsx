import clsx from 'clsx';
import { X } from 'lucide-react';
import type { ReactNode } from 'react';

interface ChipProps {
  children: ReactNode;
  tooltip?: string;
  removeLabel?: string;
  onRemove?(): void;
  className?: string;
}

export default function Chip({ children, tooltip, removeLabel, onRemove, className }: ChipProps) {
  return (
    <span
      className={clsx(
        'flex items-center gap-1 min-w-0 text-xs font-medium px-2 py-1 rounded-sm text-text-primary',
        className ?? 'bg-bg-primary',
      )}
      data-tooltip={tooltip}
    >
      <span className="truncate">{children}</span>
      {onRemove && (
        <button
          type="button"
          className="shrink-0 rounded-full p-0.5 outline-hidden hover:bg-black/20 focus-visible:ring-1 focus-visible:ring-accent transition-colors"
          aria-label={removeLabel}
          data-tooltip={removeLabel}
          onClick={(event) => {
            event.stopPropagation();
            onRemove();
          }}
        >
          <X size={12} />
        </button>
      )}
    </span>
  );
}
