import { create } from "zustand";

export interface ExitRequest { id: string; kind: "quit" | "restart" }

export interface SaveReport {
  transferId: string;
  outcome: string;
  detail?: string | null;
  backupPath?: string | null;
  paths: string[];
}

export interface ExitSnapshot {
  request: ExitRequest;
  phase: "review" | "draining" | "ready" | "leaving";
  reports: SaveReport[];
}

export const useAppExit = create<{ snapshot: ExitSnapshot | null }>(() => ({ snapshot: null }));