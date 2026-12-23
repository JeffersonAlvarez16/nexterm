import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { Dialog } from "../../components/ui/Dialog";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { useEditorStore } from "../../stores/editorStore";
import { installNativeDialog } from "../../test/nativeDialog";
import { FileEditor } from "./FileEditor";
import { TextEditorSurface } from "./TextEditorSurface";

it("keeps the line-number gutter bounded and follows the textarea scroll", () => {
  const { container } = render(<TextEditorSurface value={"x\n".repeat(20_000)} label="Long editor" onChange={() => {}} />);
  const gutter = container.querySelector(".editor-gutter")!;
  expect(gutter.children.length).toBeLessThan(3);
  expect(gutter.textContent?.split("\n").slice(0, 2)).toEqual(["1", "2"]);
  const editor = screen.getByRole<HTMLTextAreaElement>("textbox", { name:"Long editor" });
  editor.scrollTop = 12_000 * 19;
  fireEvent.scroll(editor);
  expect(gutter.textContent?.split("\n")).toContain("12001");
  expect(gutter.textContent?.split("\n").length).toBeLessThan(100);
});

it("numbers CR, CRLF and LF as one logical line break each without changing the draft", () => {
  const onChange = vi.fn();
  const { container, rerender } = render(<TextEditorSurface value={"a\rb\r\nc\nd"} label="Mixed endings" onChange={onChange} />);
  expect(screen.getByRole("textbox", { name:"Mixed endings" })).toHaveValue("a\nb\nc\nd");
  const numbers = () => container.querySelector(".editor-gutter-line")?.textContent;
  expect.soft(numbers()).toBe("1\n2\n3\n4");
  rerender(<TextEditorSurface value={"a\r"} label="Mixed endings" onChange={onChange} />);
  expect(numbers()).toBe("1\n2");
  expect(onChange).not.toHaveBeenCalled();
});

it("keeps long logical lines unwrapped and shares the gutter row height with the textarea", () => {
  const { container } = render(<TextEditorSurface value={`${"long ".repeat(2_000)}\nsecond`} label="Wide editor" onChange={() => {}} />);
  const area = container.querySelector<HTMLElement>(".editor-content-area")!;
  const gutter = area.querySelector(".editor-gutter-line");
  const editor = screen.getByRole("textbox", { name: "Wide editor" });
  expect.soft(editor).toHaveAttribute("wrap", "off");
  expect.soft(area.style.getPropertyValue("--editor-line-height")).toMatch(/^\d+(\.\d+)?px$/);
  expect(gutter).toHaveTextContent(/^1\s+2$/);
});

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
afterEach(cleanup);

it("blocks the ordinary editor's save shortcut under an archive modal and preserves saving when the editor regains focus", async () => {
  installNativeDialog();
  const invoke = vi.mocked(tauriInvoke).mockReset();
  invoke.mockResolvedValueOnce({ content:"original" }).mockResolvedValueOnce(undefined);
  const sessionId = "regular-editor-session";
  useEditorStore.getState().openDoc({ sessionId, source:"remote", name:"test.txt", path:"/srv/test.txt" });
  const ui = (open: boolean) => <I18nProvider>
    <FileEditor sessionId={sessionId} />
    <Dialog open={open} title="Archive confirmation" aria-label="Archive confirmation" aria-modal={true} onClose={() => {}}><button>Cancel</button></Dialog>
  </I18nProvider>;
  const { rerender, unmount } = render(ui(false));
  const editor = await screen.findByRole("textbox", { name:/test.txt/ });
  fireEvent.change(editor, { target:{ value:"edited" } });
  rerender(ui(true));
  fireEvent.keyDown(screen.getByRole("button", { name:"Cancel" }), { ctrlKey:true, key:"s" });
  expect(invoke.mock.calls.map(([command]) => command)).toEqual(["sftp_read_file"]);
  expect(editor).toHaveValue("edited");
  rerender(ui(false));
  fireEvent.keyDown(editor, { ctrlKey:true, key:"s" });
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("sftp_write_file", { sessionId, remotePath:"/srv/test.txt", content:"edited" }));
  await waitFor(() => expect(screen.queryByText("Unsaved changes")).toBeNull());
  unmount();
  const key = useEditorStore.getState().activeDocs.get(sessionId);
  if (key) useEditorStore.getState().closeDoc(key, sessionId);
});
