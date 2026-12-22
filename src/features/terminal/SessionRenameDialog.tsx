import { useState } from "react";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { useI18n } from "../../lib/i18n";
import type { SessionEntry } from "../../stores/sessionStore";

interface SessionRenameProps {
  session?: SessionEntry;
  onRename: (id: string, name: string) => void;
  onClose: () => void;
}

export function SessionRenameDialog({ session, onRename, onClose }: SessionRenameProps) {
  const { t } = useI18n();
  const title = t("session.rename");
  return (
    <Dialog open={Boolean(session)} onClose={onClose} title={title} aria-label={title} width="400px">
      {session && (
        <RenameForm key={session.id} initial={session.displayName ?? session.profileName}
          onSave={(value) => {
            onRename(session.id, value);
            onClose();
          }} onClose={onClose} />
      )}
    </Dialog>
  );
}

function RenameForm({ initial, onSave, onClose }: {
  initial: string;
  onSave: (value: string) => void;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const [name, setName] = useState(initial);
  return (
    <form onSubmit={(event) => { event.preventDefault(); onSave(name); }}>
      <label>
        {t("session.name")}
        <input type="text" className="input" value={name}
          onFocus={(event) => event.currentTarget.select()}
          onChange={(event) => setName(event.target.value)}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing) return;
            if (event.key === "Enter" || event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              if (event.key === "Escape") onClose();
              else onSave(name);
            }
          }} />
      </label>
      <div className="dialog-actions">
        <Button type="button" variant="ghost" onClick={onClose}>{t("general.cancel")}</Button>
        <Button type="submit">{t("general.save")}</Button>
      </div>
    </form>
  );
}
