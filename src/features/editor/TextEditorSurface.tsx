import { useMemo } from "react";

const LINE_HEIGHT = 19;

/** Shared plain-text editing surface; each caller owns its loading and save policy. */
export function TextEditorSurface({ value, label, onChange, autoFocus, readOnly }: {
  value: string;
  label: string;
  onChange: (value: string) => void;
  autoFocus?: boolean;
  readOnly?: boolean;
}) {
  const lineCount = (value.match(/\n/g)?.length ?? 0) + 1;
  const lines = useMemo(() => Array.from({ length: lineCount }, (_, i) => i + 1), [lineCount]);
  return (
    <div className="editor-content-area">
      <div className="editor-gutter" aria-hidden="true">
        {lines.map(n => <div key={n} className="editor-gutter-line" style={{ height: LINE_HEIGHT }}>{n}</div>)}
      </div>
      <textarea
        className="editor-textarea"
        aria-label={label}
        value={value}
        autoFocus={autoFocus}
        readOnly={readOnly}
        onChange={(event) => onChange(event.target.value)}
        onScroll={(event) => {
          const gutter = event.currentTarget.previousElementSibling;
          if (gutter) gutter.scrollTop = event.currentTarget.scrollTop;
        }}
        spellCheck={false}
        autoComplete="off"
        autoCorrect="off"
        autoCapitalize="off"
      />
    </div>
  );
}
