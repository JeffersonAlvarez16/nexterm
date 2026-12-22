import { useLayoutEffect, useMemo, useRef, useState } from "react";

const LINE_HEIGHT = 19;
const OVERSCAN = 4;
const GUTTER_TOP_PADDING = 8;

/** Shared plain-text editing surface; each caller owns its loading and save policy. */
export function TextEditorSurface({ value, label, onChange, autoFocus, readOnly }: {
  value: string;
  label: string;
  onChange: (value: string) => void;
  autoFocus?: boolean;
  readOnly?: boolean;
}) {
  const textarea = useRef<HTMLTextAreaElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(768);
  const lineCount = useMemo(() => {
    let count = 1;
    for (let at = value.indexOf("\n"); at !== -1; at = value.indexOf("\n", at + 1)) count++;
    return count;
  }, [value]);

  useLayoutEffect(() => {
    const field = textarea.current;
    if (!field) return;
    const measure = () => { if (field.clientHeight) setViewportHeight(field.clientHeight); };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const resize = new ResizeObserver(measure);
    resize.observe(field);
    return () => resize.disconnect();
  }, []);

  // Match the old gutter's scroll clamp when the textarea has wrapped lines.
  const gutterTop = Math.min(scrollTop, Math.max(0, lineCount * LINE_HEIGHT + GUTTER_TOP_PADDING - viewportHeight));
  const first = Math.max(0, Math.floor(gutterTop / LINE_HEIGHT) - OVERSCAN);
  const end = Math.min(lineCount, first + Math.ceil(viewportHeight / LINE_HEIGHT) + 2 * OVERSCAN);
  const lines = useMemo(() => Array.from({ length: end - first }, (_, i) => first + i + 1).join("\n"), [first, end]);
  return (
    <div className="editor-content-area">
      <div className="editor-gutter" aria-hidden="true">
        <div className="editor-gutter-line" style={{
          whiteSpace: "pre", lineHeight: `${LINE_HEIGHT}px`, transform: `translateY(${first * LINE_HEIGHT - gutterTop}px)`,
        }}>{lines}</div>
      </div>
      <textarea
        ref={textarea}
        className="editor-textarea"
        aria-label={label}
        value={value}
        autoFocus={autoFocus}
        readOnly={readOnly}
        onChange={(event) => onChange(event.target.value)}
        onScroll={(event) => setScrollTop(Math.max(0, event.currentTarget.scrollTop))}
        spellCheck={false}
        autoComplete="off"
        autoCorrect="off"
        autoCapitalize="off"
      />
    </div>
  );
}
