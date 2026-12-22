import { useEffect, useState } from "react";
import { tauriInvoke } from "../../lib/tauri";

/** The backend owns the macOS-only availability check, including in release builds. */
export function useRemoteAvailability(check = true) {
  const [available, setAvailable] = useState(false);
  useEffect(() => {
    if (!check) return;
    let current = true;
    void tauriInvoke<boolean>("remote_access_available").then(
      value => { if (current) setAvailable(value === true); },
      () => { if (current) setAvailable(false); },
    );
    return () => { current = false; };
  }, [check]);
  return available;
}
