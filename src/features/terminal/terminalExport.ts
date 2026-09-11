// features/terminal/terminalExport.ts — Terminal session buffer extraction and log export utilities
//
// Extracts terminal buffer text from xterm.js instances and formats log export filenames.

import type { Terminal } from "@xterm/xterm";

/** Options for extracting terminal buffer text. */
export interface ExtractBufferOptions {
  /**
   * Whether to strip ANSI escape sequences from the extracted text.
   * Defaults to true for clean plain text output.
   */
  stripAnsi?: boolean;
}

/**
 * Regular expression matching ANSI escape sequences including SGR color/style codes,
 * cursor and screen control codes (CSI), OSC sequences (operating system commands),
 * and character set selection codes.
 */
const ANSI_REGEX =
  /[\u001B\u009B](?:\[[0-?]*[ -/]*[@-~]|\][^\x07\u001B]*(?:\u0007|\u001B\\)|[[\\]()#;?]*(?:(?:(?:(?:;[-a-zA-Z\d\/#&.:=?%@~_]+)*|[a-zA-Z\d]+(?:;[-a-zA-Z\d\/#&.:=?%@~_]*)*)?\u0007)|(?:(?:\d{1,4}(?:;\d{0,4})*)?[\dA-PR-TZcf-nq-uy=><~])))/g;

/**
 * Strips ANSI escape sequences from a string.
 */
export function stripAnsi(text: string): string {
  return text.replace(ANSI_REGEX, "");
}

/**
 * Extracts all lines from the active xterm.js buffer.
 *
 * - Reads lines from index 0 to `terminal.buffer.active.length - 1` using `getLine(i)?.translateToString(true)`.
 * - Trims trailing blank lines while preserving non-empty lines and internal blank lines.
 * - Strips ANSI escape sequences by default unless `stripAnsi` is explicitly set to false.
 */
export function extractBufferText(
  terminal: Terminal,
  options?: ExtractBufferOptions,
): string {
  const shouldStripAnsi = options?.stripAnsi ?? true;
  const buffer = terminal?.buffer?.active;
  if (!buffer) return "";

  const length = buffer.length;
  if (length <= 0) return "";

  const lines: string[] = [];
  for (let i = 0; i < length; i++) {
    const rawLine = buffer.getLine(i)?.translateToString(true) ?? "";
    lines.push(shouldStripAnsi ? stripAnsi(rawLine) : rawLine);
  }

  // Find the last non-empty line (trailing blank line trimming)
  let lastNonEmptyIndex = lines.length - 1;
  while (lastNonEmptyIndex >= 0) {
    const currentLine = lines[lastNonEmptyIndex] ?? "";
    const textToCheck = shouldStripAnsi
      ? currentLine
      : stripAnsi(currentLine);
    if (textToCheck.trim() !== "") {
      break;
    }
    lastNonEmptyIndex--;
  }

  if (lastNonEmptyIndex < 0) {
    return "";
  }

  return lines.slice(0, lastNonEmptyIndex + 1).join("\n");
}

/**
 * Options for generating a terminal session log export filename.
 */
export interface GenerateLogFilenameOptions {
  host?: string;
  username?: string;
  date?: Date;
}

/**
 * Sanitizes a string segment for safe use in filenames across Windows, macOS, and Linux.
 * Replaces non-alphanumeric characters (other than dot and hyphen) with underscores,
 * strips leading/trailing underscores and dots, and falls back to "unknown" if empty.
 */
export function sanitizeFilenamePart(part: string): string {
  const sanitized = part
    .trim()
    .replace(/[^a-zA-Z0-9.-]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .replace(/^\.+|\.+$/g, "");
  return sanitized || "unknown";
}

/**
 * Formats a Date object into YYYYMMDD-HHmmss format.
 */
export function formatLogTimestamp(date: Date = new Date()): string {
  const yyyy = String(date.getFullYear()).padStart(4, "0");
  const mm = String(date.getMonth() + 1).padStart(2, "0");
  const dd = String(date.getDate()).padStart(2, "0");
  const hh = String(date.getHours()).padStart(2, "0");
  const min = String(date.getMinutes()).padStart(2, "0");
  const ss = String(date.getSeconds()).padStart(2, "0");
  return `${yyyy}${mm}${dd}-${hh}${min}${ss}`;
}

/**
 * Generates a standardized log filename for terminal session export.
 * Formats filename as: `nexterm-<username>@<host>-YYYYMMDD-HHmmss.log`
 * with special characters sanitized for filesystem safety.
 */
export function generateLogFilename(
  options: GenerateLogFilenameOptions = {},
): string {
  const username = sanitizeFilenamePart(options.username ?? "");
  const host = sanitizeFilenamePart(options.host ?? "");
  const timestamp = formatLogTimestamp(options.date);
  return `nexterm-${username}@${host}-${timestamp}.log`;
}
