// features/terminal/pasteSafety.ts — Paste-injection (pastejacking) guard
//
// Pure helpers used by the terminal right-click paste flow. A right-click paste
// writes the clipboard verbatim to the shell PTY. If the clipboard contains an
// embedded newline (or other shell-interpreted control character), the shell
// will EXECUTE every line the moment it is written — without the user pressing
// Enter. A malicious page can exploit this (pastejacking) by hiding extra
// commands behind a benign-looking copy. We detect that case so the UI can ask
// for confirmation before sending.
//
// These functions are pure and synchronous — no DOM, no React — so they are
// trivially unit-tested.

import type { EnvironmentTag } from "../../lib/types";

/**
 * C0/DEL control characters that are NOT ordinary horizontal whitespace.
 * Tab (\x09) is intentionally allowed because it is benign inside a single
 * command line. Newline (\x0a) and carriage return (\x0d) are command
 * separators (risky). Every other control char in U+0000–U+001F plus DEL
 * (U+007F) is also risky because the shell/terminal may interpret it
 * (e.g. ESC starting an escape sequence, NUL, vertical tab, form feed).
 */
// eslint-disable-next-line no-control-regex
const RISKY_CONTROL_CHARS = /[\x00-\x08\x0a-\x1f\x7f]/;

/**
 * Returns true when pasting `text` verbatim into the shell could run more than
 * one command, or could inject a terminal control sequence. Single-line text
 * (the common, safe case) returns false.
 *
 * Risky signals:
 *   - any newline (\n) or carriage return (\r) — a command separator
 *   - any other C0/DEL control character except horizontal tab (\t)
 */
export function isRiskyPaste(text: string): boolean {
  if (!text) return false;
  return RISKY_CONTROL_CHARS.test(text);
}

/**
 * Counts how many non-empty command lines `text` would run if pasted to the
 * shell. Splits on any newline variant (\n, \r, \r\n) and ignores blank lines
 * so a trailing newline does not inflate the count. Used to show the user how
 * many commands are about to execute ("This paste contains N lines").
 */
export function countCommandLines(text: string): number {
  if (!text) return 0;
  return text
    .split(/\r\n|\r|\n/)
    .filter((line) => line.trim().length > 0).length;
}

/* ─── Production Safety Guard Helpers ────────────────────────── */

function splitCommands(text: string): string[] {
  return text
    .split(/\r\n|\r|\n|&&|\|\||;|\|/)
    .map((cmd) => cmd.trim())
    .filter(Boolean);
}

function cleanCommand(cmd: string): string {
  let s = cmd.trim();
  // Strip variable assignments at start: e.g. "FOO=bar " or "A=1 B=2 "
  s = s.replace(/^([a-zA-Z_][a-zA-Z0-9_]*=\S*\s+)+/, "");
  // Strip sudo, doas, etc. along with their optional flags:
  // e.g. "sudo ", "sudo -u root ", "sudo -E ", "doas ", "nohup ", "exec "
  s = s.replace(
    /^(sudo(\s+-[a-zA-Z0-9_-]+(\s+\S+)?)*|doas|nohup|exec|eval)\s+/,
    "",
  );
  return s.trim();
}

function isCatastrophicRm(cmd: string): boolean {
  const cleaned = cleanCommand(cmd);
  if (!/^rm(\s+|$)/.test(cleaned)) return false;

  // Check if flags include recursive (-r, -R, -rf, -fr, --recursive)
  const hasRecursive =
    /(?:^|\s)(?:-[a-zA-Z]*[rR][a-zA-Z]*|--recursive)(?:\s|$)/.test(cleaned);
  if (!hasRecursive) return false;

  // Extract non-flag arguments as targets
  const parts = cleaned.split(/\s+/).slice(1);
  const targets = parts
    .filter((arg) => !arg.startsWith("-"))
    .map((arg) => arg.replace(/^["']|["']$/g, ""));

  return targets.some(
    (t) =>
      t === "/" ||
      t === "/*" ||
      t === "*" ||
      t === ".*" ||
      t === "~" ||
      t === "~/" ||
      t === "." ||
      t === "./",
  );
}

function isMkfs(cmd: string): boolean {
  const cleaned = cleanCommand(cmd);
  return /^mkfs(\.[a-zA-Z0-9_-]+)?(\s+|$)/.test(cleaned);
}

function isDangerousDd(cmd: string): boolean {
  const cleaned = cleanCommand(cmd);
  if (!/^dd(\s+|$)/.test(cleaned)) return false;
  return /\b(if|of)=/.test(cleaned);
}

function isShutdown(cmd: string): boolean {
  const cleaned = cleanCommand(cmd);
  return /^shutdown(\s+|$)/.test(cleaned);
}

function isReboot(cmd: string): boolean {
  const cleaned = cleanCommand(cmd);
  return /^reboot(\s+|$)/.test(cleaned);
}

function isSystemctlStop(cmd: string): boolean {
  const cleaned = cleanCommand(cmd);
  return /^(systemctl\s+stop|service\s+\S+\s+stop)(\s+|$)/.test(cleaned);
}

function isSystemHalt(cmd: string): boolean {
  const cleaned = cleanCommand(cmd);
  return /^(poweroff|halt|init\s+[06])(\s+|$)/.test(cleaned);
}

function isWipefs(cmd: string): boolean {
  const cleaned = cleanCommand(cmd);
  return /^wipefs(\s+|$)/.test(cleaned);
}

function isForkBomb(text: string): boolean {
  return /:\s*\(\s*\)\s*\{\s*:\s*\|\s*:\s*&\s*\}\s*;\s*:/.test(text);
}

function isDropDatabase(text: string): boolean {
  return /(?:^|[;\r\n]|-(?:c|e)\s+["'])\s*DROP\s+(DATABASE|SCHEMA)\b/i.test(
    text,
  );
}

/**
 * Detects catastrophic commands like `rm -rf /`, `rm -rf *`, `mkfs`, `dd if=`,
 * `DROP DATABASE`, `shutdown`, `reboot`, `systemctl stop`, `:(){ :|:& };:`.
 */
export function isDangerousProductionCommand(text: string): boolean {
  if (!text || !text.trim()) return false;

  // Patterns matching across multi-line or raw text
  if (isForkBomb(text)) return true;
  if (isDropDatabase(text)) return true;

  // Check individual commands from pipelines / chains / lines
  const commands = splitCommands(text);
  for (const cmd of commands) {
    if (isCatastrophicRm(cmd)) return true;
    if (isMkfs(cmd)) return true;
    if (isDangerousDd(cmd)) return true;
    if (isShutdown(cmd)) return true;
    if (isReboot(cmd)) return true;
    if (isSystemctlStop(cmd)) return true;
    if (isSystemHalt(cmd)) return true;
    if (isWipefs(cmd)) return true;
  }

  return false;
}

/**
 * Returns true if environment is "production" and the text is risky paste or
 * dangerous command.
 */
export function shouldWarnProductionPaste(
  environment: EnvironmentTag | undefined,
  text: string,
): boolean {
  if (environment !== "production") return false;
  return isRiskyPaste(text) || isDangerousProductionCommand(text);
}
