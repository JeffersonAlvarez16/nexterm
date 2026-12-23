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
  phase: "review" | "draining" | "ready" | "installing" | "leaving";
  native: boolean;
  reports: SaveReport[];
}

export interface ExitState {
  sequence: number;
  snapshot: ExitSnapshot | null;
  restartFailure: { id: string; message: string; archiveIds: string[] } | null;
  unknownWork: boolean;
  writing: boolean;
}

type ExitView = Pick<ExitState, "snapshot" | "unknownWork" | "writing">;
export const useAppExit = create<ExitView>(() => ({ snapshot: null, unknownWork: true, writing: false }));