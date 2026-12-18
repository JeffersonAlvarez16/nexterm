// Minimal Node builtin typings for tests that run under Vitest (Node).
// The project does not depend on @types/node; only what tests use is declared.

declare module "node:fs" {
  export function readFileSync(path: string, encoding: "utf8"): string;
}

declare module "node:path" {
  export function resolve(...segments: string[]): string;
}

declare module "node:child_process" {
  export function execFileSync(
    file: string,
    args: string[],
    options: { input?: string; encoding: "utf8"; timeout?: number },
  ): string;
}

declare module "node:module" {
  export function createRequire(url: string): { resolve(id: string): string };
}

declare module "node:path" {
  export function dirname(path: string): string;
  export function join(...segments: string[]): string;
}

declare const process: { cwd(): string; execPath: string };
