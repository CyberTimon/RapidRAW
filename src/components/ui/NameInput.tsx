import { useRef, useState } from 'react';

const stop = (event: { stopPropagation(): void }) => event.stopPropagation();

interface NameInputProps {
  className: string;
  initial: string;
  placeholder?: string;
  onDone(name: string | null): void;
}

export default function NameInput({ className, initial, placeholder, onDone }: NameInputProps) {
  const [value, setValue] = useState(initial);
  const cancelled = useRef(false);
  return (
    <input
      autoFocus
      className={className}
      value={value}
      placeholder={placeholder}
      spellCheck={false}
      onFocus={(event) => event.currentTarget.select()}
      onChange={(event) => setValue(event.target.value)}
      onBlur={() => onDone(cancelled.current ? null : value.trim())}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Enter') event.currentTarget.blur();
        if (event.key === 'Escape') {
          cancelled.current = true;
          event.currentTarget.blur();
        }
      }}
      onPointerDown={stop}
      onClick={stop}
      onDoubleClick={stop}
    />
  );
}
