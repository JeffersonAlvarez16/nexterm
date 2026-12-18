import type { TranslationKey } from "../../lib/i18n";

const nonPrinting = /[\p{C}\p{M}\p{Z}\p{Default_Ignorable_Code_Point}\u2800\u{1D159}⟨⟩]/u;

/** Display without normalizing the request. Escape the marker delimiters too,
 * so literal input can never impersonate an escaped code point. */
export function visibleText(text: string): string {
  return Array.from(text, (char) => {
    if (char === " " || !nonPrinting.test(char)) return char;
    return `⟨U+${char.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}⟩`;
  }).join("");
}

export function operationLabel(op: string): TranslationKey | undefined {
  switch (op) {
    case "list_hosts": return "agents.opHosts";
    case "run_command": return "agents.opCommand";
    case "list_dir": return "agents.opDirectory";
    case "read_file": return "agents.opRead";
  }
}
