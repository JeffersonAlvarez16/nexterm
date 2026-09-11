// src/features/terminal/sessionRecorder.test.ts — Unit tests for Asciinema v2 session recorder and hook

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act } from "@testing-library/react";
import {
  SessionRecorder,
  generateCastFilename,
  exportCastFile,
  type AsciinemaHeader,
  type AsciinemaEvent,
} from "./sessionRecorder";
import {
  useSessionRecording,
  formatRecordingDuration,
} from "./useSessionRecording";

describe("SessionRecorder — Header conforms to Asciinema v2 format", () => {
  it("initializes header with version 2, dimensions, unix timestamp, title, and TERM env", () => {
    const fixedEpochMs = 1757599000000; // 1757599000 seconds
    const recorder = new SessionRecorder({
      wallClockProvider: () => fixedEpochMs,
      timeProvider: () => 1000,
    });

    recorder.start(120, 40, "Production SSH Session");

    const header = recorder.getHeader();
    expect(header).not.toBeNull();
    expect(header).toEqual({
      version: 2,
      width: 120,
      height: 40,
      timestamp: 1757599000,
      title: "Production SSH Session",
      env: {
        TERM: "xterm-256color",
      },
    });
  });

  it("defaults title to 'NexTerm Session' when title is omitted or blank", () => {
    const recorder = new SessionRecorder();

    recorder.start(80, 24);
    expect(recorder.getHeader()?.title).toBe("NexTerm Session");

    recorder.start(80, 24, "   ");
    expect(recorder.getHeader()?.title).toBe("NexTerm Session");
  });

  it("falls back to default 80x24 dimensions when columns or rows are invalid", () => {
    const recorder = new SessionRecorder();

    recorder.start(0, 0);
    expect(recorder.getHeader()?.width).toBe(80);
    expect(recorder.getHeader()?.height).toBe(24);

    recorder.start(-50, -20);
    expect(recorder.getHeader()?.width).toBe(80);
    expect(recorder.getHeader()?.height).toBe(24);
  });

  it("returns null for getHeader when recording has not been started", () => {
    const recorder = new SessionRecorder();
    expect(recorder.getHeader()).toBeNull();
    expect(recorder.isRecording()).toBe(false);
    expect(recorder.getDuration()).toBe(0);
    expect(recorder.getEventCount()).toBe(0);
  });
});

describe("SessionRecorder — Events and relative timestamps", () => {
  it("records events with accurate relative seconds rounded to 6 decimal places", () => {
    let mockPerfTime = 1000.0;
    const recorder = new SessionRecorder({
      timeProvider: () => mockPerfTime,
    });

    recorder.start(80, 24);

    // Event 1: Immediately at start
    recorder.recordOutput("welcome\r\n");

    // Event 2: 123.4567 milliseconds later (0.123457 seconds)
    mockPerfTime += 123.4567;
    recorder.recordOutput("$ ls -la\r\n");

    // Event 3: 500 milliseconds later (0.623457 seconds total)
    mockPerfTime += 500.0;
    recorder.recordOutput("total 0\r\n");

    const events = recorder.getEvents();
    expect(events).toHaveLength(3);

    expect(events[0]).toEqual([0, "o", "welcome\r\n"]);
    expect(events[1]).toEqual([0.123457, "o", "$ ls -la\r\n"]);
    expect(events[2]).toEqual([0.623457, "o", "total 0\r\n"]);
  });

  it("ensures event type is strictly 'o' for terminal output", () => {
    const recorder = new SessionRecorder();
    recorder.start(80, 24);
    recorder.recordOutput("test data");

    const events = recorder.getEvents();
    expect(events[0]![1]).toBe("o");
    expect(events[0]![2]).toBe("test data");
  });

  it("tracks getDuration accurately during recording and after stopping", () => {
    let mockTime = 1000;
    const recorder = new SessionRecorder({
      timeProvider: () => mockTime,
    });

    recorder.start(80, 24);
    mockTime += 2500; // 2.5 seconds elapsed

    expect(recorder.getDuration()).toBe(2.5);

    mockTime += 1500; // 4.0 seconds total elapsed
    recorder.stop();

    // After stopping, duration should freeze at the stop time
    mockTime += 5000;
    expect(recorder.getDuration()).toBe(4.0);
  });
});

describe("SessionRecorder — Multiple writes, empty writes, and Uint8Array data", () => {
  it("handles multiple consecutive writes and maintains correct event count", () => {
    const recorder = new SessionRecorder();
    recorder.start(80, 24);

    for (let i = 1; i <= 5; i++) {
      recorder.recordOutput(`line ${i}\n`);
      expect(recorder.getEventCount()).toBe(i);
    }

    expect(recorder.getEvents()).toHaveLength(5);
  });

  it("ignores empty writes without creating empty events or crashing", () => {
    const recorder = new SessionRecorder();
    recorder.start(80, 24);

    // Empty string writes
    recorder.recordOutput("");
    expect(recorder.getEventCount()).toBe(0);

    // Empty Uint8Array write
    recorder.recordOutput(new Uint8Array(0));
    expect(recorder.getEventCount()).toBe(0);

    // Valid write after empty write succeeds
    recorder.recordOutput("valid chunk");
    expect(recorder.getEventCount()).toBe(1);
    expect(recorder.getEvents()[0]![2]).toBe("valid chunk");
  });

  it("handles binary Uint8Array data chunks correctly", () => {
    const recorder = new SessionRecorder();
    recorder.start(80, 24);

    const encoder = new TextEncoder();
    const binaryData = encoder.encode("echo 'Hello Asciinema'\r\n");

    recorder.recordOutput(binaryData);

    const events = recorder.getEvents();
    expect(events).toHaveLength(1);
    expect(events[0]![2]).toBe("echo 'Hello Asciinema'\r\n");
  });

  it("handles multi-byte unicode and emojis in Uint8Array chunks", () => {
    const recorder = new SessionRecorder();
    recorder.start(80, 24);

    const encoder = new TextEncoder();
    const unicodeString = "NexTerm 🚀 Terminal español: ñ, á, é, í, ó, ú; 日本語";
    const binaryData = encoder.encode(unicodeString);

    recorder.recordOutput(binaryData);

    const events = recorder.getEvents();
    expect(events).toHaveLength(1);
    expect(events[0]![2]).toBe(unicodeString);
  });

  it("safely ignores writes when recording is not active", () => {
    const recorder = new SessionRecorder();

    // Write before start
    recorder.recordOutput("ignored before start");
    expect(recorder.getEventCount()).toBe(0);

    recorder.start(80, 24);
    recorder.recordOutput("captured");
    expect(recorder.getEventCount()).toBe(1);

    recorder.stop();

    // Write after stop
    recorder.recordOutput("ignored after stop");
    expect(recorder.getEventCount()).toBe(1);
  });
});

describe("generateCastFilename", () => {
  it("generates filename with username, host, and formatted timestamp", () => {
    const fixedDate = new Date(2026, 8, 11, 14, 30, 45); // 2026-09-11 14:30:45
    const filename = generateCastFilename({
      username: "admin",
      host: "ubuntu-server",
      date: fixedDate,
    });

    expect(filename).toBe("nexterm-admin@ubuntu-server-20260911-143045.cast");
  });

  it("sanitizes special characters in username and host", () => {
    const fixedDate = new Date(2026, 8, 11, 14, 30, 45);
    const filename = generateCastFilename({
      username: "corp\\john doe",
      host: "10.0.0.1:2222",
      date: fixedDate,
    });

    expect(filename).toBe(
      "nexterm-corp_john_doe@10.0.0.1_2222-20260911-143045.cast",
    );
  });

  it("falls back to 'unknown' when username or host are missing", () => {
    const fixedDate = new Date(2026, 8, 11, 14, 30, 45);

    expect(generateCastFilename({ host: "prod.internal", date: fixedDate })).toBe(
      "nexterm-unknown@prod.internal-20260911-143045.cast",
    );

    expect(generateCastFilename({ username: "deployer", date: fixedDate })).toBe(
      "nexterm-deployer@unknown-20260911-143045.cast",
    );

    expect(generateCastFilename({ date: fixedDate })).toBe(
      "nexterm-unknown@unknown-20260911-143045.cast",
    );

    expect(generateCastFilename({})).toMatch(
      /^nexterm-unknown@unknown-\d{8}-\d{6}\.cast$/,
    );
  });
});

describe("SessionRecorder — Stop returns complete valid JSON Lines string", () => {
  it("produces valid JSON Lines format that can be parsed line-by-line", () => {
    let mockTime = 1000;
    const recorder = new SessionRecorder({
      wallClockProvider: () => 1757599000000,
      timeProvider: () => mockTime,
    });

    recorder.start(100, 30, "Asciinema Test");

    mockTime += 100;
    recorder.recordOutput("echo 'Hello World'\r\n");

    mockTime += 200;
    recorder.recordOutput("Hello World\r\n");

    mockTime += 50;
    const castString = recorder.stop();

    expect(typeof castString).toBe("string");
    expect(castString.endsWith("\n")).toBe(true);

    const lines = castString.trim().split("\n");
    expect(lines).toHaveLength(3); // 1 header + 2 events

    // Line 0: Header
    const parsedHeader: AsciinemaHeader = JSON.parse(lines[0]!);
    expect(parsedHeader.version).toBe(2);
    expect(parsedHeader.width).toBe(100);
    expect(parsedHeader.height).toBe(30);
    expect(parsedHeader.title).toBe("Asciinema Test");
    expect(parsedHeader.timestamp).toBe(1757599000);
    expect(parsedHeader.env.TERM).toBe("xterm-256color");

    // Line 1: Event 1
    const parsedEvent1: AsciinemaEvent = JSON.parse(lines[1]!);
    expect(parsedEvent1).toEqual([0.1, "o", "echo 'Hello World'\r\n"]);

    // Line 2: Event 2
    const parsedEvent2: AsciinemaEvent = JSON.parse(lines[2]!);
    expect(parsedEvent2).toEqual([0.3, "o", "Hello World\r\n"]);
  });

  it("returns the same cast output on repeated stop calls", () => {
    const recorder = new SessionRecorder();
    recorder.start(80, 24);
    recorder.recordOutput("data\n");

    const firstStop = recorder.stop();
    const secondStop = recorder.stop();

    expect(firstStop).toBe(secondStop);
    expect(recorder.isRecording()).toBe(false);
  });

  it("returns empty string when stop is called before start", () => {
    const recorder = new SessionRecorder();
    expect(recorder.stop()).toBe("");
  });

  it("resets previous state when start is called again", () => {
    const recorder = new SessionRecorder();
    recorder.start(80, 24, "First Session");
    recorder.recordOutput("first session output\n");
    recorder.stop();

    expect(recorder.getEventCount()).toBe(1);

    recorder.start(120, 40, "Second Session");
    expect(recorder.isRecording()).toBe(true);
    expect(recorder.getEventCount()).toBe(0);
    expect(recorder.getHeader()?.title).toBe("Second Session");
    expect(recorder.getHeader()?.width).toBe(120);

    recorder.recordOutput("second session output\n");
    const output = recorder.stop();
    const lines = output.trim().split("\n");
    expect(lines).toHaveLength(2); // 1 header + 1 event
    expect(JSON.parse(lines[1]!)[2]).toBe("second session output\n");
  });
});

describe("exportCastFile", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("returns error on empty cast content", async () => {
    const result = await exportCastFile("", "session.cast");
    expect(result.success).toBe(false);
    expect(result.error).toBe("Empty cast content");
  });

  it("falls back to browser Blob download when document is available", async () => {
    const mockClick = vi.fn();
    const mockAppendChild = vi.fn();
    const mockRemoveChild = vi.fn();

    const originalCreateElement = document.createElement.bind(document);
    vi.spyOn(document, "createElement").mockImplementation((tagName: string) => {
      if (tagName === "a") {
        const anchor = originalCreateElement("a");
        anchor.click = mockClick;
        return anchor;
      }
      return originalCreateElement(tagName);
    });
    vi.spyOn(document.body, "appendChild").mockImplementation(mockAppendChild);
    vi.spyOn(document.body, "removeChild").mockImplementation(mockRemoveChild);

    const mockCreateObjectURL = vi.fn().mockReturnValue("blob:mock-url");
    const mockRevokeObjectURL = vi.fn();
    globalThis.URL.createObjectURL = mockCreateObjectURL;
    globalThis.URL.revokeObjectURL = mockRevokeObjectURL;

    const result = await exportCastFile('{"version":2}\n', "test.cast");

    expect(result.success).toBe(true);
    expect(mockClick).toHaveBeenCalled();
    expect(mockCreateObjectURL).toHaveBeenCalled();
    expect(mockRevokeObjectURL).toHaveBeenCalledWith("blob:mock-url");
  });
});

describe("formatRecordingDuration", () => {
  it("formats seconds into MM:SS format", () => {
    expect(formatRecordingDuration(0)).toBe("00:00");
    expect(formatRecordingDuration(5)).toBe("00:05");
    expect(formatRecordingDuration(59)).toBe("00:59");
    expect(formatRecordingDuration(60)).toBe("01:00");
    expect(formatRecordingDuration(125)).toBe("02:05");
  });

  it("formats longer durations into HH:MM:SS format", () => {
    expect(formatRecordingDuration(3600)).toBe("01:00:00");
    expect(formatRecordingDuration(3665)).toBe("01:01:05");
    expect(formatRecordingDuration(7325)).toBe("02:02:05");
  });

  it("handles negative or fractional durations gracefully", () => {
    expect(formatRecordingDuration(-10)).toBe("00:00");
    expect(formatRecordingDuration(14.85)).toBe("00:14");
  });
});

describe("useSessionRecording hook", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("initializes in idle state", () => {
    const { result } = renderHook(() => useSessionRecording());

    expect(result.current.isRecording).toBe(false);
    expect(result.current.duration).toBe(0);
    expect(result.current.formattedDuration).toBe("00:00");
    expect(result.current.eventCount).toBe(0);
    expect(result.current.castData).toBeNull();
  });

  it("starts recording and updates duration and event count with timer", () => {
    const onStart = vi.fn();
    const onStop = vi.fn();
    const { result } = renderHook(() =>
      useSessionRecording({
        cols: 100,
        rows: 30,
        title: "Hook Test",
        updateIntervalMs: 500,
        onStart,
        onStop,
      }),
    );

    act(() => {
      result.current.startRecording();
    });

    expect(result.current.isRecording).toBe(true);
    expect(onStart).toHaveBeenCalled();

    act(() => {
      result.current.recordOutput("chunk 1");
    });
    expect(result.current.eventCount).toBe(1);

    // Advance fake timer
    act(() => {
      vi.advanceTimersByTime(1000);
    });

    expect(result.current.duration).toBeGreaterThanOrEqual(1);

    // Stop recording
    let cast: string = "";
    act(() => {
      cast = result.current.stopRecording();
    });

    expect(result.current.isRecording).toBe(false);
    expect(typeof cast).toBe("string");
    expect(result.current.castData).toBe(cast);
    expect(onStop).toHaveBeenCalledWith(cast);
  });

  it("resets state when resetRecording is called", () => {
    const { result } = renderHook(() => useSessionRecording());

    act(() => {
      result.current.startRecording(80, 24);
      result.current.recordOutput("hello");
    });

    expect(result.current.eventCount).toBe(1);

    act(() => {
      result.current.resetRecording();
    });

    expect(result.current.isRecording).toBe(false);
    expect(result.current.duration).toBe(0);
    expect(result.current.eventCount).toBe(0);
    expect(result.current.castData).toBeNull();
  });
});
