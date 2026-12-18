import type { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { afterEach, describe, expect, it, vi } from "vitest";

const CSI = "\x1b[";
const OSC = "\x1b]";
const ST = "\x1b\\";
const encoder = new TextEncoder();

// Approximate Vim startup with real xterm.js, including split control strings,
// a separate synchronized-output end, and output at the SSH batch scale.
const startup = [
  `${CSI}22;0;0t${CSI}?1049h${CSI}?1h\x1b=${CSI}?2004h${CSI}?25l`,
  `${CSI}c${CSI}>c${CSI}6n${CSI}>4;2m${CSI}>q${OSC}10;`,
  `?\x07${OSC}11;?${ST}${CSI}?2026$p${CSI}?2004$p${CSI}2 q\x1bP$q q${ST}`,
  `${CSI}?2026h${CSI}2J${CSI}H${CSI}1;1H` + `${CSI}2K~\r\n`.repeat(1300),
  `${CSI}1;1H` + `${CSI}0m${CSI}2K~\r\n`.repeat(740),
  `${CSI}1;1H${CSI}2K${CSI}?25h`,
];

function writeAll(term: Terminal, chunks: string[]) {
  const completed: number[] = [];
  chunks.forEach((chunk, index) => term.write(encoder.encode(chunk), () => completed.push(index)));
  return vi.waitFor(() => expect(completed).toEqual(chunks.map((_, index) => index)));
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("real xterm with Vim-style output", () => {
  it.each(["visible", "hidden"])("drains all writes when %s, even before synchronized output ends", async (visibility) => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    // xterm uses a canvas context for CSS color parsing, not for the DOM renderer.
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const { Terminal } = await import("@xterm/xterm");
    vi.stubGlobal("matchMedia", () => ({ addListener() {}, removeListener() {} }));
    const hidden = visibility === "hidden";
    vi.stubGlobal("IntersectionObserver", class {
      constructor(private readonly notify: IntersectionObserverCallback) {}
      observe() {
        this.notify([{ isIntersecting: !hidden } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
      }
      disconnect() {}
    });
    const parent = document.createElement("div");
    parent.style.cssText = `width: 800px; height: 600px; display: ${hidden ? "none" : "block"}`;
    document.body.appendChild(parent);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(hidden ? 0 : 320);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(hidden ? 0 : 20);
    const term = new Terminal({ allowProposedApi: true, screenReaderMode: true });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new SearchAddon());
    term.loadAddon(new WebLinksAddon());
    const replies: string[] = [];
    term.onData(reply => replies.push(reply));

    try {
      term.open(parent);
      term.element!.style.padding = "0px";
      if (!hidden) fit.fit();
      expect(term.rows).toBe(hidden ? 24 : 30);
      await writeAll(term, startup);
      expect(term.buffer.active.type).toBe("alternate");
      expect(term.modes.bracketedPasteMode).toBe(true);
      expect(replies).toEqual(expect.arrayContaining([
        expect.stringMatching(/^\x1b\[\?/),
        expect.stringMatching(/^\x1b\[>/),
        expect.stringMatching(/^\x1b\[\d+;\d+R$/),
        expect.stringMatching(/^\x1b\]10;rgb:/),
        expect.stringMatching(/^\x1b\]11;rgb:/),
        `${CSI}?2026;2$y`,
        `${CSI}?2004;1$y`,
        `\x1bP1$r2 q${ST}`,
      ]));
      await writeAll(term, [`${CSI}?2026l`, "hola"]);
      expect(term.buffer.active.getLine(0)?.translateToString(true)).toBe("hola");
      await writeAll(term, [`${CSI}>4;0m${CSI}?2004l${CSI}?1l\x1b>${CSI}?1049l${CSI}23;0;0t`]);
      expect(term.buffer.active.type).toBe("normal");
      expect(term.modes.bracketedPasteMode).toBe(false);
      expect(errors).not.toHaveBeenCalled();
    } finally {
      term.dispose();
      parent.remove();
    }
  });
});
