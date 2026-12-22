export function isVaultLockedError(error: unknown): boolean {
  // Tauri serializes AppError as its display text.
  return String(error).includes("Vault is locked");
}
