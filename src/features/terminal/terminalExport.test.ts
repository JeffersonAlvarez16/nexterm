// src/features/terminal/terminalExport.test.ts — Unit tests for terminal export and log naming

import { describe, it, expect } from "vitest";
import type { Terminal } from "@xterm/xterm";
import {
  extractBufferText,
  generateLogFilename,
  stripAnsi,
  sanitizeFilenamePart,
  formatLogTimestamp,
} from "./terminalExport";
import {
  getTerminalBufferText,
  _testSeedTerminalInstance,
} from "./useTerminal";

/** Helper to create a mock xterm.js Terminal instance with active buffer lines. */
function createMockTerminal(lines: string[]): Terminal {
  return {
    buffer: {
      active: {
        length: lines.length,
        getLine: (i: number) => {
          if (i < 0 || i >= lines.length) return undefined;
          const lineStr = lines[i] ?? "";
          return {
            translateToString: (trimRight?: boolean) => {
              return trimRight ? lineStr.trimEnd() : lineStr;
            },
          };
        },
      },
    },
  } as unknown as Terminal;
}

describe("stripAnsi", () => {
  it("removes basic 16-color ANSI SGR escape codes", () => {
    const raw = "\x1b[31mError message\x1b[0m";
    expect(stripAnsi(raw)).toBe("Error message");
  });

  it("removes compound ANSI SGR style and color codes", () => {
    const raw = "\x1b[1;32;40mBold Green on Black\x1b[0m";
    expect(stripAnsi(raw)).toBe("Bold Green on Black");
  });

  it("removes 256-color ANSI escape sequences", () => {
    const raw = "\x1b[38;5;196mColor 196\x1b[48;5;232m on dark bg\x1b[0m";
    expect(stripAnsi(raw)).toBe("Color 196 on dark bg");
  });

  it("removes 24-bit TrueColor RGB escape sequences", () => {
    const raw = "\x1b[38;2;255;100;50mCustom RGB\x1b[0m";
    expect(stripAnsi(raw)).toBe("Custom RGB");
  });

  it("removes screen and cursor control sequences (CSI)", () => {
    const raw = "\x1b[2J\x1b[H\x1b[?25hTop left visible cursor";
    expect(stripAnsi(raw)).toBe("Top left visible cursor");
  });

  it("removes OSC escape sequences with BEL or ST terminators", () => {
    const withBel = "\x1b]0;Window Title\x07Hello from terminal";
    const withSt = "\x1b]2;Another Title\x1b\\Output text";
    expect(stripAnsi(withBel)).toBe("Hello from terminal");
    expect(stripAnsi(withSt)).toBe("Output text");
  });

  it("leaves plain text untouched", () => {
    const plain = "echo 'Hello World' && ls -la";
    expect(stripAnsi(plain)).toBe(plain);
  });
});

describe("extractBufferText", () => {
  it("extracts text lines from active buffer mock", () => {
    const terminal = createMockTerminal([
      "Linux ubuntu-server 5.15.0- generic",
      "user@ubuntu:~$ ls -la",
      "total 12",
      "-rw-r--r-- 1 user user 220 Mar 20 .bashrc",
    ]);

    const result = extractBufferText(terminal);
    expect(result).toBe(
      "Linux ubuntu-server 5.15.0- generic\n" +
        "user@ubuntu:~$ ls -la\n" +
        "total 12\n" +
        "-rw-r--r-- 1 user user 220 Mar 20 .bashrc",
    );
  });

  it("strips trailing blank lines while preserving meaningful terminal output", () => {
    const terminal = createMockTerminal([
      "Welcome to Ubuntu 22.04",
      "",
      "Last login: Fri Sep 11 12:00:00 2026",
      "user@ubuntu:~$ uptime",
      " 13:43:00 up 10 days",
      "",
      "    ",
      "",
    ]);

    const result = extractBufferText(terminal);
    expect(result).toBe(
      "Welcome to Ubuntu 22.04\n\n" +
        "Last login: Fri Sep 11 12:00:00 2026\n" +
        "user@ubuntu:~$ uptime\n" +
        " 13:43:00 up 10 days",
    );
  });

  it("returns empty string when active buffer has only blank lines", () => {
    const terminal = createMockTerminal(["", "   ", "\t", ""]);
    expect(extractBufferText(terminal)).toBe("");
  });

  it("returns empty string when active buffer has length 0", () => {
    const terminal = createMockTerminal([]);
    expect(extractBufferText(terminal)).toBe("");
  });

  it("handles missing or undefined buffer gracefully", () => {
    const emptyTerminal = {} as Terminal;
    expect(extractBufferText(emptyTerminal)).toBe("");
  });

  it("handles sparse lines where getLine returns undefined", () => {
    const terminal = {
      buffer: {
        active: {
          length: 3,
          getLine: (i: number) => {
            if (i === 0) {
              return { translateToString: () => "First line" };
            }
            return undefined;
          },
        },
      },
    } as unknown as Terminal;

    expect(extractBufferText(terminal)).toBe("First line");
  });

  it("strips ANSI escape sequences by default", () => {
    const terminal = createMockTerminal([
      "\x1b[32muser@host\x1b[0m:\x1b[34m/var/log\x1b[0m$ ls",
      "\x1b[1;31merror.log\x1b[0m  access.log",
    ]);

    const result = extractBufferText(terminal);
    expect(result).toBe("user@host:/var/log$ ls\nerror.log  access.log");
  });

  it("strips ANSI escape sequences when stripAnsi is explicitly true", () => {
    const terminal = createMockTerminal([
      "\x1b[33mWarning: high memory usage\x1b[0m",
    ]);

    const result = extractBufferText(terminal, { stripAnsi: true });
    expect(result).toBe("Warning: high memory usage");
  });

  it("preserves ANSI escape sequences when stripAnsi is false", () => {
    const rawLines = [
      "\x1b[32muser@host\x1b[0m:\x1b[34m/var/log\x1b[0m$ ls",
      "\x1b[1;31merror.log\x1b[0m",
      "",
    ];
    const terminal = createMockTerminal(rawLines);

    const result = extractBufferText(terminal, { stripAnsi: false });
    expect(result).toBe(
      "\x1b[32muser@host\x1b[0m:\x1b[34m/var/log\x1b[0m$ ls\n\x1b[1;31merror.log\x1b[0m",
    );
  });

  it("strips trailing blank lines that contain only ANSI reset sequences", () => {
    const terminal = createMockTerminal([
      "Command output",
      "\x1b[0m",
      "   \x1b[0m   ",
      "",
    ]);

    const result = extractBufferText(terminal);
    expect(result).toBe("Command output");
  });
});

describe("sanitizeFilenamePart", () => {
  it("replaces special characters with underscores", () => {
    expect(sanitizeFilenamePart("user:name")).toBe("user_name");
    expect(sanitizeFilenamePart("domain/user")).toBe("domain_user");
    expect(sanitizeFilenamePart("host\\node")).toBe("host_node");
    expect(sanitizeFilenamePart("host*name?")).toBe("host_name");
    expect(sanitizeFilenamePart("my host")).toBe("my_host");
  });

  it("preserves alphanumeric characters, dots, and hyphens", () => {
    expect(sanitizeFilenamePart("ec2-user-1")).toBe("ec2-user-1");
    expect(sanitizeFilenamePart("192.168.1.100")).toBe("192.168.1.100");
    expect(sanitizeFilenamePart("app-server.prod.net")).toBe(
      "app-server.prod.net",
    );
  });

  it("deduplicates consecutive invalid characters", () => {
    expect(sanitizeFilenamePart("server:::22///ssh")).toBe("server_22_ssh");
  });

  it("strips leading and trailing underscores and dots", () => {
    expect(sanitizeFilenamePart("___admin___")).toBe("admin");
    expect(sanitizeFilenamePart(".hidden.")).toBe("hidden");
  });

  it("falls back to 'unknown' for empty or entirely invalid inputs", () => {
    expect(sanitizeFilenamePart("")).toBe("unknown");
    expect(sanitizeFilenamePart("   ")).toBe("unknown");
    expect(sanitizeFilenamePart("???***///")).toBe("unknown");
  });
});

describe("formatLogTimestamp", () => {
  it("formats dates into YYYYMMDD-HHmmss format with padding", () => {
    const fixedDate = new Date(2026, 0, 5, 4, 3, 2); // 2026-01-05 04:03:02
    expect(formatLogTimestamp(fixedDate)).toBe("20260105-040302");
  });

  it("formats dates with two-digit months, days, and times", () => {
    const fixedDate = new Date(2026, 8, 11, 13, 43, 47); // 2026-09-11 13:43:47
    expect(formatLogTimestamp(fixedDate)).toBe("20260911-134347");
  });
});

describe("generateLogFilename", () => {
  it("generates filename with username, host, and formatted timestamp", () => {
    const fixedDate = new Date(2026, 8, 11, 13, 43, 47);
    const filename = generateLogFilename({
      username: "ubuntu",
      host: "prod-server.internal",
      date: fixedDate,
    });

    expect(filename).toBe(
      "nexterm-ubuntu@prod-server.internal-20260911-134347.log",
    );
  });

  it("sanitizes special characters in username and host", () => {
    const fixedDate = new Date(2026, 8, 11, 13, 43, 47);
    const filename = generateLogFilename({
      username: "corp\\alice",
      host: "192.168.1.50:2222",
      date: fixedDate,
    });

    expect(filename).toBe(
      "nexterm-corp_alice@192.168.1.50_2222-20260911-134347.log",
    );
  });

  it("falls back to 'unknown' for missing username or host", () => {
    const fixedDate = new Date(2026, 8, 11, 13, 43, 47);

    expect(generateLogFilename({ host: "my-host", date: fixedDate })).toBe(
      "nexterm-unknown@my-host-20260911-134347.log",
    );

    expect(generateLogFilename({ username: "my-user", date: fixedDate })).toBe(
      "nexterm-my-user@unknown-20260911-134347.log",
    );

    expect(generateLogFilename({ date: fixedDate })).toBe(
      "nexterm-unknown@unknown-20260911-134347.log",
    );

    expect(generateLogFilename({})).toMatch(
      /^nexterm-unknown@unknown-\d{8}-\d{6}\.log$/,
    );
  });

  it("generates valid filename matching format pattern when date is omitted", () => {
    const filename = generateLogFilename({
      username: "deploy",
      host: "cluster-worker-1",
    });

    expect(filename).toMatch(
      /^nexterm-deploy@cluster-worker-1-\d{8}-\d{6}\.log$/,
    );
  });
});

describe("getTerminalBufferText", () => {
  it("returns null when terminalId is not found", () => {
    expect(getTerminalBufferText("non-existent-id")).toBeNull();
  });

  it("returns null when terminal instance is disposed", () => {
    const terminal = createMockTerminal(["Line from terminal"]);
    _testSeedTerminalInstance("disposed-term-id", {
      terminal,
      disposed: true,
    } as unknown as Parameters<typeof _testSeedTerminalInstance>[1]);

    expect(getTerminalBufferText("disposed-term-id")).toBeNull();
  });

  it("extracts buffer text from a registered live terminal instance", () => {
    const terminal = createMockTerminal([
      "\x1b[32mhello live terminal\x1b[0m",
      "",
    ]);
    _testSeedTerminalInstance("live-term-id", {
      terminal,
      disposed: false,
    } as unknown as Parameters<typeof _testSeedTerminalInstance>[1]);

    // Strips ANSI by default
    expect(getTerminalBufferText("live-term-id")).toBe("hello live terminal");

    // Preserves ANSI when stripAnsi is false
    expect(getTerminalBufferText("live-term-id", false)).toBe(
      "\x1b[32mhello live terminal\x1b[0m",
    );
  });
});
