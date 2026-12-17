// Minimal Node builtin typings for tests that run under Vitest (Node).
// The project does not depend on @types/node; only what tests use is declared.

declare module "node:fs" {
  export function readFileSync(path: string, encoding: "utf8"): string;
}

declare module "node:path" {
  export function resolve(...segments: string[]): string;
}

declare const process: { cwd(): string };
