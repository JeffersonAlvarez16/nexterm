// src/features/terminal/useSessionRecording.ts — React hook for Asciinema terminal session recording
//
// Manages recording state (idle / recording), duration timer, event counting,
// and start/stop/export actions.

import { useState, useRef, useCallback, useEffect, useMemo } from "react";
import {
  SessionRecorder,
  generateCastFilename,
  exportCastFile,
  type SessionRecorderOptions,
  type ExportCastResult,
} from "./sessionRecorder";

/**
 * Options for configuring useSessionRecording hook.
 */
export interface UseSessionRecordingOptions extends SessionRecorderOptions {
  /** Default terminal width (columns) */
  cols?: number;
  /** Default terminal height (rows) */
  rows?: number;
  /** Default session title */
  title?: string;
  /** Default host for filename generation */
  host?: string;
  /** Default username for filename generation */
  username?: string;
  /** Callback fired when recording starts */
  onStart?: () => void;
  /** Callback fired when recording stops, receiving the full .cast content */
  onStop?: (castData: string) => void;
  /** Interval in milliseconds to update the duration timer (defaults to 500ms) */
  updateIntervalMs?: number;
}

/**
 * Value returned by the useSessionRecording hook.
 */
export interface UseSessionRecordingReturn {
  /** Whether recording is currently in progress */
  isRecording: boolean;
  /** Total elapsed recording time in seconds */
  duration: number;
  /** Formatted duration string (e.g. "00:00", "01:23") */
  formattedDuration: string;
  /** Total number of terminal output events recorded */
  eventCount: number;
  /** The generated .cast string from the most recent completed recording, or null */
  castData: string | null;
  /** Starts terminal session recording */
  startRecording: (cols?: number, rows?: number, title?: string) => void;
  /** Records a chunk of terminal output (string or Uint8Array) */
  recordOutput: (data: string | Uint8Array) => void;
  /** Stops recording and returns the complete .cast string */
  stopRecording: () => string;
  /** Resets recording state and clears captured data */
  resetRecording: () => void;
  /** Exports or saves the recorded .cast file */
  exportRecording: (options?: {
    host?: string;
    username?: string;
    filename?: string;
  }) => Promise<ExportCastResult>;
  /** Reference to the underlying SessionRecorder instance */
  recorder: SessionRecorder;
}

/**
 * Formats a duration in seconds into MM:SS or HH:MM:SS format.
 *
 * @param seconds Elapsed seconds
 * @returns Formatted time string
 */
export function formatRecordingDuration(seconds: number): string {
  const totalSeconds = Math.max(0, Math.floor(seconds));
  const hrs = Math.floor(totalSeconds / 3600);
  const mins = Math.floor((totalSeconds % 3600) / 60);
  const secs = totalSeconds % 60;

  const mm = String(mins).padStart(2, "0");
  const ss = String(secs).padStart(2, "0");

  if (hrs > 0) {
    const hh = String(hrs).padStart(2, "0");
    return `${hh}:${mm}:${ss}`;
  }
  return `${mm}:${ss}`;
}

/**
 * React hook for managing Asciinema terminal session recording.
 *
 * Handles recording state, duration timer updates, event counting,
 * and saving/exporting .cast files.
 */
export function useSessionRecording(
  options: UseSessionRecordingOptions = {},
): UseSessionRecordingReturn {
  const recorderRef = useRef<SessionRecorder | null>(null);
  if (!recorderRef.current) {
    recorderRef.current = new SessionRecorder({
      timeProvider: options.timeProvider,
      wallClockProvider: options.wallClockProvider,
    });
  }

  const [isRecording, setIsRecording] = useState(false);
  const [duration, setDuration] = useState(0);
  const [eventCount, setEventCount] = useState(0);
  const [castData, setCastData] = useState<string | null>(null);

  const intervalRef = useRef<ReturnType<typeof setInterval> | null>(null);

  // Keep latest callbacks/options in refs to avoid recreating callbacks
  const optionsRef = useRef(options);
  optionsRef.current = options;

  const clearTimer = useCallback(() => {
    if (intervalRef.current !== null) {
      clearInterval(intervalRef.current);
      intervalRef.current = null;
    }
  }, []);

  // Clean up interval on unmount
  useEffect(() => {
    return () => {
      clearTimer();
    };
  }, [clearTimer]);

  const startRecording = useCallback(
    (cols?: number, rows?: number, title?: string) => {
      const opts = optionsRef.current;
      const effectiveCols = cols ?? opts.cols ?? 80;
      const effectiveRows = rows ?? opts.rows ?? 24;
      const effectiveTitle = title ?? opts.title ?? "NexTerm Session";

      clearTimer();

      const recorder = recorderRef.current!;
      recorder.start(effectiveCols, effectiveRows, effectiveTitle);

      setIsRecording(true);
      setDuration(0);
      setEventCount(0);
      setCastData(null);

      const updateInterval = opts.updateIntervalMs ?? 500;
      intervalRef.current = setInterval(() => {
        setDuration(recorder.getDuration());
        setEventCount(recorder.getEventCount());
      }, updateInterval);

      opts.onStart?.();
    },
    [clearTimer],
  );

  const recordOutput = useCallback((data: string | Uint8Array) => {
    const recorder = recorderRef.current!;
    recorder.recordOutput(data);
    setEventCount(recorder.getEventCount());
  }, []);

  const stopRecording = useCallback((): string => {
    clearTimer();

    const recorder = recorderRef.current!;
    const output = recorder.stop();

    setIsRecording(false);
    setDuration(recorder.getDuration());
    setEventCount(recorder.getEventCount());
    setCastData(output);

    optionsRef.current.onStop?.(output);
    return output;
  }, [clearTimer]);

  const resetRecording = useCallback(() => {
    clearTimer();
    setIsRecording(false);
    setDuration(0);
    setEventCount(0);
    setCastData(null);
  }, [clearTimer]);

  const exportRecording = useCallback(
    async (exportOpts?: {
      host?: string;
      username?: string;
      filename?: string;
    }): Promise<ExportCastResult> => {
      const recorder = recorderRef.current!;
      const dataToExport =
        castData ?? (recorder.isRecording() ? stopRecording() : null);

      if (!dataToExport) {
        return { success: false, error: "No recording data available to export" };
      }

      const opts = optionsRef.current;
      const filename =
        exportOpts?.filename ??
        generateCastFilename({
          host: exportOpts?.host ?? opts.host,
          username: exportOpts?.username ?? opts.username,
        });

      return await exportCastFile(dataToExport, filename);
    },
    [castData, stopRecording],
  );

  const formattedDuration = useMemo(
    () => formatRecordingDuration(duration),
    [duration],
  );

  return {
    isRecording,
    duration,
    formattedDuration,
    eventCount,
    castData,
    startRecording,
    recordOutput,
    stopRecording,
    resetRecording,
    exportRecording,
    recorder: recorderRef.current,
  };
}
