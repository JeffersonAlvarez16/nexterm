// Model the native dialog API missing from jsdom, including the queued close event.
export function installNativeDialog() {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    if (!this.open) return;
    this.open = false;
    setTimeout(() => this.dispatchEvent(new Event("close")), 0);
  };
}

export function escapeNativeDialog(dialog: HTMLDialogElement) {
  if (dialog.dispatchEvent(new Event("cancel", { cancelable: true }))) dialog.close();
}

export async function flushNativeDialogEvents() {
  await new Promise((resolve) => setTimeout(resolve, 0));
}
