// features/terminal/pasteSafety.test.ts — TDD: paste-guard unit (RED first)
//
// Pure unit tests for isRiskyPaste + countCommandLines.
// No DOM, no React — pure Node. No mocks needed.
//
// A "risky" paste is one that, when written verbatim to a shell PTY, would
// execute more than one command without the user having a chance to review it
// (pastejacking / pastejacking-style injection). The signal is any embedded
// newline (\n or \r) or other C0 control characters the shell would interpret.

import { describe, it, expect } from "vitest";
import {
  isRiskyPaste,
  countCommandLines,
  isDangerousProductionCommand,
  shouldWarnProductionPaste,
} from "./pasteSafety";

describe("isRiskyPaste", () => {
  it("returns false for empty string", () => {
    expect(isRiskyPaste("")).toBe(false);
  });

  it("returns false for a plain single-line command (safe)", () => {
    expect(isRiskyPaste("echo hello world")).toBe(false);
  });

  it("returns false for a single line with leading/trailing spaces (safe)", () => {
    expect(isRiskyPaste("   ls -la   ")).toBe(false);
  });

  it("returns false for tabs (whitespace, not a command separator)", () => {
    expect(isRiskyPaste("echo\tfoo\tbar")).toBe(false);
  });

  it("returns true for a trailing newline (risky — would auto-run)", () => {
    expect(isRiskyPaste("rm -rf /\n")).toBe(true);
  });

  it("returns true for a trailing carriage return (risky)", () => {
    expect(isRiskyPaste("rm -rf /\r")).toBe(true);
  });

  it("returns true for an embedded newline between two commands (risky)", () => {
    expect(isRiskyPaste("echo hi\nrm -rf /")).toBe(true);
  });

  it("returns true for CRLF line endings (risky)", () => {
    expect(isRiskyPaste("a\r\nb")).toBe(true);
  });

  it("returns true for an embedded ESC control character (risky)", () => {
    // ESC (\x1b) could start a terminal escape sequence
    expect(isRiskyPaste("ls\x1bfoo")).toBe(true);
  });

  it("returns true for a NUL control character (risky)", () => {
    expect(isRiskyPaste("ls\x00foo")).toBe(true);
  });

  it("returns true for a vertical tab control character (risky)", () => {
    expect(isRiskyPaste("ls\x0bfoo")).toBe(true);
  });
});

describe("countCommandLines", () => {
  it("returns 1 for a single line with no terminator", () => {
    expect(countCommandLines("echo hi")).toBe(1);
  });

  it("returns 1 for a single line with a trailing newline", () => {
    expect(countCommandLines("echo hi\n")).toBe(1);
  });

  it("returns 2 for two newline-separated commands", () => {
    expect(countCommandLines("echo hi\nrm -rf /")).toBe(2);
  });

  it("returns 2 for two CRLF-separated commands with trailing CRLF", () => {
    expect(countCommandLines("a\r\nb\r\n")).toBe(2);
  });

  it("ignores blank lines between commands", () => {
    expect(countCommandLines("a\n\n\nb")).toBe(2);
  });

  it("returns 0 for empty string", () => {
    expect(countCommandLines("")).toBe(0);
  });

  it("returns 0 for whitespace-only input", () => {
    expect(countCommandLines("   \n  \n")).toBe(0);
  });
});

describe("isDangerousProductionCommand", () => {
  it("returns false for empty or whitespace-only text", () => {
    expect(isDangerousProductionCommand("")).toBe(false);
    expect(isDangerousProductionCommand("   ")).toBe(false);
    expect(isDangerousProductionCommand("\n\t  \n")).toBe(false);
  });

  it("returns false for benign commands", () => {
    expect(isDangerousProductionCommand("ls -la")).toBe(false);
    expect(isDangerousProductionCommand("echo hello world")).toBe(false);
    expect(isDangerousProductionCommand("git status")).toBe(false);
    expect(isDangerousProductionCommand("cd /var/log && tail -f syslog")).toBe(
      false,
    );
  });

  it("does not trigger on similar words used as arguments or subcommands", () => {
    expect(
      isDangerousProductionCommand('git commit -m "fix reboot logic"'),
    ).toBe(false);
    expect(
      isDangerousProductionCommand("git checkout -b shutdown-handler"),
    ).toBe(false);
    expect(isDangerousProductionCommand("cat mkfs.log")).toBe(false);
    expect(isDangerousProductionCommand("echo dd if=/dev/null")).toBe(false);
    expect(isDangerousProductionCommand("systemctl status nginx")).toBe(false);
    expect(isDangerousProductionCommand("systemctl start nginx")).toBe(false);
    expect(isDangerousProductionCommand("systemctl restart docker")).toBe(false);
  });

  describe("rm -rf catastrophic deletion", () => {
    it("detects rm -rf / and variations", () => {
      expect(isDangerousProductionCommand("rm -rf /")).toBe(true);
      expect(isDangerousProductionCommand("rm -fr /")).toBe(true);
      expect(isDangerousProductionCommand("rm -r -f /")).toBe(true);
      expect(isDangerousProductionCommand("rm -Rf /")).toBe(true);
      expect(isDangerousProductionCommand("rm -rf /*")).toBe(true);
      expect(isDangerousProductionCommand("sudo rm -rf /")).toBe(true);
      expect(
        isDangerousProductionCommand("rm -rf / --no-preserve-root"),
      ).toBe(true);
      expect(isDangerousProductionCommand('rm -rf "/"')).toBe(true);
      expect(isDangerousProductionCommand("rm -rf '/'")).toBe(true);
    });

    it("detects rm -rf * and variations", () => {
      expect(isDangerousProductionCommand("rm -rf *")).toBe(true);
      expect(isDangerousProductionCommand("rm -fr *")).toBe(true);
      expect(isDangerousProductionCommand("rm -r -f *")).toBe(true);
      expect(isDangerousProductionCommand("sudo rm -rf *")).toBe(true);
      expect(isDangerousProductionCommand('rm -rf "*"')).toBe(true);
      expect(isDangerousProductionCommand("rm -rf .*")).toBe(true);
    });

    it("detects recursive deletion of current directory or home directory", () => {
      expect(isDangerousProductionCommand("rm -rf .")).toBe(true);
      expect(isDangerousProductionCommand("rm -rf ./")).toBe(true);
      expect(isDangerousProductionCommand("rm -rf ~")).toBe(true);
      expect(isDangerousProductionCommand("rm -rf ~/")).toBe(true);
    });

    it("does not flag non-catastrophic rm calls", () => {
      expect(isDangerousProductionCommand("rm file.txt")).toBe(false);
      expect(isDangerousProductionCommand("rm -f file.txt")).toBe(false);
      expect(isDangerousProductionCommand("rm -rf node_modules")).toBe(false);
      expect(isDangerousProductionCommand("rm -rf ./dist")).toBe(false);
      expect(isDangerousProductionCommand("rm -rf /tmp/test-build")).toBe(false);
    });
  });

  describe("mkfs disk formatting", () => {
    it("detects mkfs variants", () => {
      expect(isDangerousProductionCommand("mkfs /dev/sda1")).toBe(true);
      expect(isDangerousProductionCommand("mkfs.ext4 /dev/nvme0n1")).toBe(true);
      expect(isDangerousProductionCommand("mkfs.xfs -f /dev/sdb")).toBe(true);
      expect(isDangerousProductionCommand("sudo mkfs.btrfs /dev/sda")).toBe(true);
      expect(isDangerousProductionCommand("mkfs")).toBe(true);
    });
  });

  describe("dd raw block device writing", () => {
    it("detects dd with if= parameter", () => {
      expect(
        isDangerousProductionCommand("dd if=/dev/zero of=/dev/sda"),
      ).toBe(true);
      expect(isDangerousProductionCommand("dd if=/dev/urandom of=/dev/sdb")).toBe(
        true,
      );
      expect(
        isDangerousProductionCommand("sudo dd if=ubuntu.iso of=/dev/sdc"),
      ).toBe(true);
      expect(isDangerousProductionCommand("dd if=")).toBe(true);
    });

    it("does not flag dd --help", () => {
      expect(isDangerousProductionCommand("dd --help")).toBe(false);
    });
  });

  describe("DROP DATABASE SQL command", () => {
    it("detects DROP DATABASE and DROP SCHEMA case-insensitively", () => {
      expect(isDangerousProductionCommand("DROP DATABASE production;")).toBe(
        true,
      );
      expect(isDangerousProductionCommand("drop database test_db")).toBe(true);
      expect(isDangerousProductionCommand("DROP SCHEMA public CASCADE;")).toBe(
        true,
      );
    });

    it("does not flag standard SQL queries", () => {
      expect(isDangerousProductionCommand("SELECT * FROM databases;")).toBe(
        false,
      );
      expect(
        isDangerousProductionCommand(
          "INSERT INTO logs (message) VALUES ('drop database was skipped')",
        ),
      ).toBe(false);
    });
  });

  describe("system lifecycle commands", () => {
    it("detects shutdown commands", () => {
      expect(isDangerousProductionCommand("shutdown")).toBe(true);
      expect(isDangerousProductionCommand("shutdown -h now")).toBe(true);
      expect(isDangerousProductionCommand("shutdown -r now")).toBe(true);
      expect(isDangerousProductionCommand("sudo shutdown -h 0")).toBe(true);
    });

    it("detects reboot commands", () => {
      expect(isDangerousProductionCommand("reboot")).toBe(true);
      expect(isDangerousProductionCommand("sudo reboot")).toBe(true);
      expect(isDangerousProductionCommand("reboot -f")).toBe(true);
    });

    it("detects systemctl stop", () => {
      expect(isDangerousProductionCommand("systemctl stop nginx")).toBe(true);
      expect(
        isDangerousProductionCommand("sudo systemctl stop docker.service"),
      ).toBe(true);
      expect(isDangerousProductionCommand("service nginx stop")).toBe(true);
    });

    it("detects halt, poweroff, and init 0/6", () => {
      expect(isDangerousProductionCommand("halt")).toBe(true);
      expect(isDangerousProductionCommand("poweroff")).toBe(true);
      expect(isDangerousProductionCommand("init 0")).toBe(true);
      expect(isDangerousProductionCommand("init 6")).toBe(true);
      expect(isDangerousProductionCommand("sudo poweroff")).toBe(true);
      expect(isDangerousProductionCommand("wipefs -a /dev/sda")).toBe(true);
    });
  });

  describe("fork bomb", () => {
    it("detects standard and formatted fork bombs", () => {
      expect(isDangerousProductionCommand(":(){ :|:& };:")).toBe(true);
      expect(isDangerousProductionCommand(":(){:|:&};:")).toBe(true);
      expect(isDangerousProductionCommand(":() { : | : & }; :")).toBe(true);
    });
  });

  describe("chained commands and scripts", () => {
    it("detects dangerous commands inside command chains and pipes", () => {
      expect(isDangerousProductionCommand("cd /var/www && rm -rf *")).toBe(true);
      expect(isDangerousProductionCommand("echo 1; reboot")).toBe(true);
      expect(isDangerousProductionCommand("yes | sudo rm -rf /")).toBe(true);
      expect(
        isDangerousProductionCommand("echo 'deploying'\nsudo shutdown now\necho 'done'"),
      ).toBe(true);
    });
  });
});

describe("shouldWarnProductionPaste", () => {
  it("returns false for non-production environments even with dangerous commands", () => {
    expect(shouldWarnProductionPaste(undefined, "rm -rf /")).toBe(false);
    expect(shouldWarnProductionPaste("development", "rm -rf /")).toBe(false);
    expect(shouldWarnProductionPaste("staging", "rm -rf /")).toBe(false);
    expect(shouldWarnProductionPaste("development", "reboot")).toBe(false);
    expect(shouldWarnProductionPaste("staging", "shutdown -h now")).toBe(false);
    expect(shouldWarnProductionPaste("staging", "echo 1\necho 2")).toBe(false);
  });

  it("returns false in production for safe single-line commands", () => {
    expect(shouldWarnProductionPaste("production", "ls -la")).toBe(false);
    expect(shouldWarnProductionPaste("production", "echo hello world")).toBe(
      false,
    );
    expect(shouldWarnProductionPaste("production", "git status")).toBe(false);
    expect(shouldWarnProductionPaste("production", "")).toBe(false);
  });

  it("returns true in production for dangerous commands without newlines", () => {
    expect(shouldWarnProductionPaste("production", "rm -rf /")).toBe(true);
    expect(shouldWarnProductionPaste("production", "rm -rf *")).toBe(true);
    expect(shouldWarnProductionPaste("production", "reboot")).toBe(true);
    expect(shouldWarnProductionPaste("production", "shutdown -h now")).toBe(
      true,
    );
    expect(
      shouldWarnProductionPaste("production", "DROP DATABASE production"),
    ).toBe(true);
    expect(
      shouldWarnProductionPaste("production", "mkfs.ext4 /dev/sda1"),
    ).toBe(true);
    expect(
      shouldWarnProductionPaste("production", "dd if=/dev/zero of=/dev/sda"),
    ).toBe(true);
    expect(
      shouldWarnProductionPaste("production", "systemctl stop nginx"),
    ).toBe(true);
    expect(shouldWarnProductionPaste("production", ":(){ :|:& };:")).toBe(true);
  });

  it("returns true in production for multi-line / risky pastes (pastejacking guard)", () => {
    expect(shouldWarnProductionPaste("production", "echo 1\necho 2")).toBe(true);
    expect(shouldWarnProductionPaste("production", "ls -la\n")).toBe(true);
    expect(shouldWarnProductionPaste("production", "ls\x1bfoo")).toBe(true);
  });

  it("returns true in production when command is both dangerous and multiline", () => {
    expect(shouldWarnProductionPaste("production", "rm -rf /\n")).toBe(true);
    expect(shouldWarnProductionPaste("production", "echo 'hi'\nreboot\n")).toBe(
      true,
    );
  });
});
