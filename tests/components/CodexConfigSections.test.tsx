import { fireEvent, render, screen } from "@testing-library/react";
import { beforeAll, expect, it, vi } from "vitest";
import { CodexConfigSection } from "@/components/providers/forms/CodexConfigSections";

vi.mock("@/components/JsonEditor", () => ({ default: () => null }));

beforeAll(() => {
  if ("scrollIntoView" in HTMLElement.prototype) return;
  Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
    configurable: true,
    value: vi.fn(),
  });
  return () => {
    Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
  };
});

async function chooseWindow(name: string) {
  fireEvent.keyDown(screen.getByRole("combobox"), { key: "ArrowDown" });
  fireEvent.click(await screen.findByRole("option", { name }));
}

it("switches the provider window and its linked threshold without touching profile overrides", async () => {
  const onChange = vi.fn();
  const profile = "[profiles.work]\nmodel_context_window = 128000\n";
  render(<CodexConfigSection value={profile} onChange={onChange} />);
  expect(onChange).not.toHaveBeenCalled();
  await chooseWindow("512K");
  expect(onChange).toHaveBeenLastCalledWith(
    "model_context_window = 512000\nmodel_auto_compact_token_limit = 460800\n" +
      profile,
  );
  await chooseWindow("1M");
  expect(onChange).toHaveBeenLastCalledWith(
    "model_context_window = 1000000\nmodel_auto_compact_token_limit = 900000\n" +
      profile,
  );
  await chooseWindow("codexConfig.contextWindowPerModel");
  expect(onChange).toHaveBeenLastCalledWith(profile);
});

it("shows custom TOML values and preserves a manually edited limit when switching presets", async () => {
  const onChange = vi.fn();
  render(
    <CodexConfigSection
      value={
        "model_context_window = 272_000 # local\nmodel_auto_compact_token_limit = 210000\n"
      }
      onChange={onChange}
    />,
  );
  expect(screen.getByRole("combobox")).toHaveTextContent("272000");
  fireEvent.change(screen.getByRole("textbox"), {
    target: { value: "190000" },
  });
  await chooseWindow("512K");
  expect(onChange).toHaveBeenLastCalledWith(
    "model_context_window = 512000 # local\nmodel_auto_compact_token_limit = 190000\n",
  );
  await chooseWindow("codexConfig.contextWindowPerModel");
  expect(onChange).toHaveBeenLastCalledWith(
    "model_auto_compact_token_limit = 190000\n",
  );
  fireEvent.change(screen.getByRole("textbox"), { target: { value: "" } });
  expect(onChange).toHaveBeenLastCalledWith("");
});
