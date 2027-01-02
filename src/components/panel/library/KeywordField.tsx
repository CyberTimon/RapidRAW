import { forwardRef, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Plus } from 'lucide-react';
import clsx from 'clsx';
import { useOrganizeStore, ensureKeywordTree } from '../../../store/useOrganizeStore';
import {
  KeywordPath,
  keywordKey,
  keywordLabel,
  keywordLeaf,
  keywordParentLabel,
  matchKeywords,
  parseKeyword,
  resolveKeyword,
} from '../../../utils/keywords';

export interface KeywordFieldHandle {
  focus(): void;
  text(): string;
  resolved(): KeywordPath;
}

interface KeywordFieldProps {
  addLabel?: string;
  autoFocus?: boolean;
  className?: string;
  inputClassName?: string;
  initialText?: string;
  onEscape?(): void;
  onSubmit(path: KeywordPath): Promise<boolean | void> | boolean | void;
  onSubmitList?(paths: Array<KeywordPath>): Promise<boolean | void> | boolean | void;
  onTextChange?(text: string): void;
  placeholder?: string;
}

interface Choice {
  path: KeywordPath;
  created: boolean;
}

const MAX_MATCHES = 8;

const KeywordField = forwardRef<KeywordFieldHandle, KeywordFieldProps>(function KeywordField(
  {
    addLabel,
    autoFocus,
    className,
    inputClassName,
    initialText = '',
    onEscape,
    onSubmit,
    onSubmitList,
    onTextChange,
    placeholder,
  },
  ref,
) {
  const flatKeywords = useOrganizeStore((state) => state.flatKeywords);
  const [text, setText] = useState(initialText);
  const [isOpen, setIsOpen] = useState(false);
  const [highlight, setHighlight] = useState(0);
  const [rect, setRect] = useState<DOMRect | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const listEnd = onSubmitList ? text.lastIndexOf(',') + 1 : 0;
  const earlier = text.slice(0, listEnd);
  const current = text.slice(listEnd);

  const choices = useMemo<Array<Choice>>(() => {
    const typed = parseKeyword(current);
    if (typed.length === 0) return [];
    const leaf = keywordLeaf(typed);
    const matches = matchKeywords(flatKeywords, current, MAX_MATCHES).map((keyword) => ({
      path:
        keyword.count === 0 && keywordLeaf(keyword.path).toLocaleLowerCase() === leaf.toLocaleLowerCase()
          ? [...keyword.path.slice(0, -1), leaf]
          : keyword.path,
      created: false,
    }));
    const typedKey = keywordKey(typed).toLocaleLowerCase();
    const exists = matches.some((choice) => keywordKey(choice.path).toLocaleLowerCase() === typedKey);
    return exists ? matches : [...matches, { path: typed, created: true }];
  }, [flatKeywords, current]);

  const defaultHighlight = useMemo(() => {
    const leaf = keywordLeaf(parseKeyword(current)).toLocaleLowerCase();
    const synonyms = new Map(flatKeywords.map((keyword) => [keywordKey(keyword.path), keyword.synonyms]));
    const completes = choices.findIndex(
      (choice) =>
        !choice.created &&
        [keywordLeaf(choice.path), ...(synonyms.get(keywordKey(choice.path)) ?? [])].some((name) =>
          name.toLocaleLowerCase().startsWith(leaf),
        ),
    );
    return completes !== -1 ? completes : Math.max(0, choices.length - 1);
  }, [choices, flatKeywords, current]);

  useEffect(() => setHighlight(defaultHighlight), [defaultHighlight]);

  useEffect(() => {
    if (autoFocus) inputRef.current?.focus();
  }, [autoFocus]);

  useLayoutEffect(() => {
    if (isOpen && boxRef.current) setRect(boxRef.current.getBoundingClientRect());
  }, [isOpen, text]);

  const resolved = () =>
    resolveKeyword(flatKeywords, (isOpen ? choices[highlight]?.path : null) ?? parseKeyword(current));

  useImperativeHandle(ref, () => ({
    focus: () => inputRef.current?.focus(),
    text: () => text,
    resolved,
  }));

  const updateText = (value: string) => {
    setText(value);
    setIsOpen(true);
    onTextChange?.(value);
  };

  const submit = async (path: KeywordPath) => {
    const list = [...earlier.split(',').map(parseKeyword), path]
      .filter((keyword) => keyword.length > 0)
      .map((keyword) => resolveKeyword(flatKeywords, keyword));
    if (list.length === 0) return;
    const result = list.length > 1 && onSubmitList ? await onSubmitList(list) : await onSubmit(list[0]);
    if (result === false) return;
    updateText('');
    setIsOpen(false);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    e.stopPropagation();
    if (e.key === 'ArrowDown' && choices.length > 0) {
      e.preventDefault();
      setIsOpen(true);
      setHighlight((index) => (index + 1) % choices.length);
    } else if (e.key === 'ArrowUp' && choices.length > 0) {
      e.preventDefault();
      setHighlight((index) => (index - 1 + choices.length) % choices.length);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      void submit(resolved());
    } else if (e.key === 'Tab' && isOpen && choices[highlight] && !choices[highlight].created) {
      e.preventDefault();
      updateText(`${earlier}${earlier ? ' ' : ''}${choices[highlight].path.join(' > ')}`);
    } else if (e.key === 'Escape') {
      if (isOpen && text) {
        e.preventDefault();
        e.nativeEvent.stopImmediatePropagation();
        setIsOpen(false);
      } else {
        onEscape?.();
      }
    }
  };

  const showList = isOpen && choices.length > 0 && rect;

  return (
    <div ref={boxRef} className={clsx('relative flex items-center', className)}>
      <input
        ref={inputRef}
        type="text"
        value={text}
        onChange={(e) => updateText(e.target.value)}
        onKeyDown={handleKeyDown}
        onFocus={() => {
          ensureKeywordTree();
          setIsOpen(true);
        }}
        onBlur={() => setIsOpen(false)}
        placeholder={placeholder}
        className={clsx(
          'bg-transparent border-none outline-hidden w-full text-text-primary placeholder-text-tertiary',
          inputClassName ?? 'text-xs',
        )}
      />
      {addLabel && (
        <button
          type="button"
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => void submit(resolved())}
          disabled={!text.trim()}
          className="shrink-0 text-text-secondary hover:text-accent disabled:opacity-30 transition-colors"
          data-tooltip={addLabel}
        >
          <Plus size={14} />
        </button>
      )}
      {showList &&
        createPortal(
          <div
            role="menu"
            className="fixed z-[110] bg-surface/95 backdrop-blur-md rounded-lg shadow-xl p-1 overflow-hidden"
            style={{ left: rect.left, top: rect.bottom + 4, width: Math.max(rect.width, 220) }}
            onMouseDown={(e) => e.preventDefault()}
          >
            {choices.map((choice, index) => (
              <button
                key={`${choice.created ? '+' : ''}${keywordKey(choice.path)}`}
                type="button"
                role="option"
                aria-selected={index === highlight}
                onMouseEnter={() => setHighlight(index)}
                onClick={() => void submit(choice.path)}
                className={clsx(
                  'w-full flex items-center gap-2 px-2 py-1.5 rounded-md text-left text-xs',
                  index === highlight ? 'bg-menu-hover' : 'hover:bg-menu-hover',
                )}
                data-tooltip={keywordLabel(choice.path)}
              >
                {choice.created && <Plus size={12} className="shrink-0 text-text-secondary" />}
                <span className="truncate text-text-primary font-medium">
                  {choice.created ? keywordLabel(choice.path) : keywordLeaf(choice.path)}
                </span>
                {!choice.created && choice.path.length > 1 && (
                  <span className="truncate text-text-tertiary ml-auto pl-2">{keywordParentLabel(choice.path)}</span>
                )}
              </button>
            ))}
          </div>,
          document.body,
        )}
    </div>
  );
});

export default KeywordField;
