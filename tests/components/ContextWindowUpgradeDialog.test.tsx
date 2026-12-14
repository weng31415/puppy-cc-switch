import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createTestQueryClient } from "../utils/testQueryClient";
import {
  ContextWindowUpgradeDialog,
  contextWindowUpgradePending,
} from "@/components/ContextWindowUpgradeDialog";
import type { Settings } from "@/types";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  invoke,
}));
vi.mock("@/lib/query", () => ({
  useSettingsQuery: () => ({ data: { firstRunNoticeConfirmed: true } }),
}));
vi.mock("@/components/shell/NewLayoutDialog", () => ({
  useNewLayoutNoticePending: () => false,
}));
vi.mock("@/lib/toast", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

function renderDialog() {
  return render(
    <QueryClientProvider client={createTestQueryClient()}>
      <ContextWindowUpgradeDialog />
    </QueryClientProvider>,
  );
}

describe("Context window upgrade", () => {
  beforeEach(() => {
    invoke.mockReset().mockResolvedValueOnce(true).mockResolvedValue(false);
  });

  it("only requests a decision for pending, offered or interrupted upgrades", () => {
    const pending = (
      contextWindowV1: NonNullable<
        Settings["localMigrations"]
      >["contextWindowV1"],
    ) =>
      contextWindowUpgradePending({
        localMigrations: { contextWindowV1 },
      } as Settings);
    expect(pending("pending")).toBe(true);
    expect(pending({ offered: [4, 0, 42] })).toBe(true);
    expect(pending("applying")).toBe(true);
    expect(pending("enabled")).toBe(false);
    expect(pending("declined")).toBe(false);
    expect(pending({ deferred: [4, 0, 42] })).toBe(false);
  });

  it.each(["apply", "decline", "later"])(
    "sends the user's %s decision",
    async (action) => {
      renderDialog();
      fireEvent.click(
        await screen.findByRole("button", { name: "contextUpgrade." + action }),
      );
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(invoke.mock.calls).toEqual([
        ["context_window_upgrade", { action: "check" }],
        ["context_window_upgrade", { action }],
      ]);
    },
  );

  it("treats closing the prompt as deferral", async () => {
    renderDialog();
    fireEvent.keyDown(await screen.findByRole("dialog"), { key: "Escape" });
    await waitFor(() =>
      expect(invoke).toHaveBeenLastCalledWith("context_window_upgrade", {
        action: "later",
      }),
    );
  });

  it("allows closing after a failed write without changing the decision", async () => {
    invoke.mockRejectedValueOnce(new Error("write failed"));
    renderDialog();
    fireEvent.click(
      await screen.findByRole("button", { name: "contextUpgrade.apply" }),
    );
    expect(await screen.findByText("common.retry")).toBeInTheDocument();
    fireEvent.click(screen.getByText("common.close"));
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
