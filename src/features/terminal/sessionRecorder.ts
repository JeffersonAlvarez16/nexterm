// src/features/terminal/sessionRecorder.ts — Asciinema v2 (.cast) terminal session recorder engine
//
// Implements the Asciinema v2 JSON Lines specification for recording terminal sessions:
// - Header: {"version": 2, "width": cols, "height": rows, "timestamp": unixTimestamp, "title": "...", "env": {"TERM": "xterm-256color"}}
// - Events: [relativeSecondsElapsed, "o", textChunk] with relative seconds rounded to 6 decimal places.

import { sanitizeFilenamePart, formatLogTimestamp } from "./terminalExport";

/**
 * Asciinema v2 file header definition.
 * Represents the first line in an Asciinema .cast file.
 */
export interface AsciinemaHeader {
  version: 2;
  width: number;
  height: number;
  timestamp: number;
  title: string;
  env: {
    TERM: string;
    [key: string]: string;
  };
  [key: string]: unknown;
}

/**
 * Asciinema event type identifier.
 * - "o": stdout/output data emitted by the terminal
 * - "i": stdin/input data typed into the terminal
 * - "m": marker/annotation
 */
export type AsciinemaEventType = "o" | "i" | "m";

/**
 * Asciinema event tuple: [relativeSeconds, eventType, dataChunk].
 * Relative seconds is a float rounded to 6 decimal places (microsecond precision).
 */
export type AsciinemaEvent = [number, AsciinemaEventType, string];

/**
 * Configuration options for SessionRecorder.
 */
export interface SessionRecorderOptions {
  /** Custom function returning monotonic time in milliseconds (defaults to performance.now) */
  timeProvider?: () => number;
  /** Custom function returning wall-clock time in milliseconds (defaults to Date.now) */
  wallClockProvider?: () => number;
}

/**
 * Options for generating a standardized .cast filename.
 */
export interface GenerateCastFilenameOptions {
  host?: string;
  username?: string;
  date?: Date;
}

/**
 * Result returned by exportCastFile.
 */
export interface ExportCastResult {
  success: boolean;
  filePath?: string;
  canceled?: boolean;
  error?: string;
}

/**
 * Generates a standardized filename for an Asciinema .cast session recording.
 * Format: `nexterm-<username>@<host>-YYYYMMDD-HHmmss.cast`
 * Sanitizes special characters for filesystem safety across platforms.
 */
export function generateCastFilename(
  options: GenerateCastFilenameOptions = {},
): string {
  const username = sanitizeFilenamePart(options.username ?? "");
  const host = sanitizeFilenamePart(options.host ?? "");
  const timestamp = formatLogTimestamp(options.date);
  return `nexterm-${username}@${host}-${timestamp}.cast`;
}

/**
 * Exports a .cast recording string to disk using Tauri native dialog if available,
 * or falls back to browser Blob download in web environments.
 */
export async function exportCastFile(
  castContent: string,
  defaultFilename: string,
): Promise<ExportCastResult> {
  if (!castContent) {
    return { success: false, error: "Empty cast content" };
  }

  // Attempt Tauri native dialog & filesystem write
  try {
    if (
      typeof window !== "undefined" &&
      ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
    ) {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const { writeTextFile } = await import("@tauri-apps/plugin-fs");

      const filePath = await save({
        defaultPath: defaultFilename,
        filters: [{ name: "Asciinema Cast", extensions: ["cast"] }],
      });

      if (!filePath) {
        return { success: false, canceled: true };
      }

      await writeTextFile(filePath, castContent);
      return { success: true, filePath };
    }
  } catch {
    // Continue to browser fallback if Tauri is unavailable or throws
  }

  // Browser Blob download fallback
  try {
    if (
      typeof document !== "undefined" &&
      typeof Blob !== "undefined" &&
      typeof URL !== "undefined"
    ) {
      const blob = new Blob([castContent], {
        type: "application/x-asciinema;charset=utf-8",
      });
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = defaultFilename;
      document.body.appendChild(anchor);
      anchor.click();
      document.body.removeChild(anchor);
      URL.revokeObjectURL(url);
      return { success: true };
    }
  } catch (err) {
    return {
      success: false,
      error: err instanceof Error ? err.message : String(err),
    };
  }

  return {
    success: false,
    error: "No filesystem or download mechanism available in this environment",
  };
}

/**
 * Asciinema v2 terminal session recorder engine.
 *
 * Records terminal dimensions, timing, and output chunks into the standard
 * Asciinema v2 (.cast) JSON Lines format.
 */
export class SessionRecorder {
  private _isRecording = false;
  private header: AsciinemaHeader | null = null;
  private events: AsciinemaEvent[] = [];
  private startTimestamp = 0;
  private startPerfTime = 0;
  private endPerfTime?: number;
  private castOutput = "";
  private textDecoder = new TextDecoder("utf-8");

  private readonly timeProvider: () => number;
  private readonly wallClockProvider: () => number;

  constructor(options?: SessionRecorderOptions) {
    this.timeProvider =
      options?.timeProvider ??
      (() =>
        typeof performance !== "undefined" ? performance.now() : Date.now());
    this.wallClockProvider = options?.wallClockProvider ?? (() => Date.now());
  }

  /**
   * Starts a new terminal session recording.
   *
   * @param cols Number of terminal columns (width)
   * @param rows Number of terminal rows (height)
   * @param title Optional title for the recording (defaults to "NexTerm Session")
   */
  start(cols: number, rows: number, title?: string): void {
    const width = typeof cols === "number" && cols > 0 ? cols : 80;
    const height = typeof rows === "number" && rows > 0 ? rows : 24;
    const sessionTitle =
      title && title.trim().length > 0 ? title.trim() : "NexTerm Session";

    this.startTimestamp = this.wallClockProvider();
    this.startPerfTime = this.timeProvider();
    this.endPerfTime = undefined;
    this._isRecording = true;
    this.events = [];
    this.castOutput = "";
    this.textDecoder = new TextDecoder("utf-8");

    this.header = {
      version: 2,
      width,
      height,
      timestamp: Math.floor(this.startTimestamp / 1000),
      title: sessionTitle,
      env: {
        TERM: "xterm-256color",
      },
    };
  }

  /**
   * Records a chunk of terminal output data.
   * Accepts either a UTF-8 string or binary Uint8Array chunk from the terminal stream.
   * Empty chunks and writes when not actively recording are safely ignored.
   *
   * @param data String or Uint8Array terminal output
   */
  recordOutput(data: string | Uint8Array): void {
    if (!this._isRecording || !this.header) {
      return;
    }

    let textChunk: string;
    if (typeof data === "string") {
      textChunk = data;
    } else if (data instanceof Uint8Array || ArrayBuffer.isView(data)) {
      textChunk = this.textDecoder.decode(data, { stream: true });
    } else {
      textChunk = String(data);
    }

    // Ignore empty writes to keep .cast files compact and clean
    if (textChunk.length === 0) {
      return;
    }

    const now = this.timeProvider();
    const relativeSeconds = Math.max(0, (now - this.startPerfTime) / 1000);
    // Relative seconds rounded to 6 decimal places (microsecond precision)
    const roundedSeconds = Number(relativeSeconds.toFixed(6));

    this.events.push([roundedSeconds, "o", textChunk]);
  }

  /**
   * Stops the current recording and serializes the recorded session into
   * a complete Asciinema v2 JSON Lines (.cast) string.
   *
   * @returns Complete .cast JSON Lines string
   */
  stop(): string {
    if (!this._isRecording) {
      return this.castOutput;
    }

    // Flush any pending multi-byte UTF-8 data
    const remaining = this.textDecoder.decode();
    if (remaining.length > 0) {
      const now = this.timeProvider();
      const relativeSeconds = Math.max(0, (now - this.startPerfTime) / 1000);
      const roundedSeconds = Number(relativeSeconds.toFixed(6));
      this.events.push([roundedSeconds, "o", remaining]);
    }

    this.endPerfTime = this.timeProvider();
    this._isRecording = false;

    if (!this.header) {
      this.castOutput = "";
      return "";
    }

    const headerLine = JSON.stringify(this.header);
    const eventLines = this.events.map((event) => JSON.stringify(event));
    this.castOutput = [headerLine, ...eventLines].join("\n") + "\n";
    return this.castOutput;
  }

  /**
   * Returns true if recording is currently in progress.
   */
  isRecording(): boolean {
    return this._isRecording;
  }

  /**
   * Returns the total elapsed recording duration in seconds.
   * If recording is active, returns time elapsed since start.
   * If stopped, returns total duration between start and stop.
   */
  getDuration(): number {
    if (!this.header) {
      return 0;
    }
    if (this._isRecording) {
      const elapsed = Math.max(
        0,
        (this.timeProvider() - this.startPerfTime) / 1000,
      );
      return Number(elapsed.toFixed(6));
    }
    if (this.endPerfTime !== undefined) {
      const elapsed = Math.max(
        0,
        (this.endPerfTime - this.startPerfTime) / 1000,
      );
      return Number(elapsed.toFixed(6));
    }
    return 0;
  }

  /**
   * Returns the count of output events recorded so far.
   */
  getEventCount(): number {
    return this.events.length;
  }

  /**
   * Returns a copy of the recorded header, or null if recording hasn't started.
   */
  getHeader(): AsciinemaHeader | null {
    return this.header ? { ...this.header, env: { ...this.header.env } } : null;
  }

  /**
   * Returns an array of the recorded events.
   */
  getEvents(): ReadonlyArray<AsciinemaEvent> {
    return [...this.events];
  }
}
