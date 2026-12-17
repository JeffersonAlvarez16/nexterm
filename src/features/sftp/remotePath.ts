// Preserve remote traversal semantics: resolving ".." is the server's job.
export function normalizeRemotePath(path: string): string {
  const collapsed = path.replace(/\/{2,}/g, "/");
  return collapsed === "/" ? "/" : collapsed.replace(/\/$/, "");
}

export function joinRemotePath(parent: string, name: string): string {
  return normalizeRemotePath(`${parent}/${name}`);
}
