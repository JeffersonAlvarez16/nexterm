import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { useUpdateStore } from "../../stores/updateStore";
import { installNativeDialog } from "../../test/nativeDialog";
import { UpdateDialog } from "./UpdateDialog";

it("dismisses the update error with Later", () => {
  installNativeDialog();
  useUpdateStore.getState().reset();
  useUpdateStore.getState().setError("installer refused");
  render(<UpdateDialog />, { wrapper: I18nProvider });
  fireEvent.click(screen.getByRole("button", { name: "Later" }));
  expect(screen.queryByText("installer refused")).not.toBeInTheDocument();
  useUpdateStore.getState().reset();
});
