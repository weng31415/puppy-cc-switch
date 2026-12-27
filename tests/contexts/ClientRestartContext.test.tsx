import {
  act,
  cleanup,
  fireEvent,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  ClientRestartProvider,
  useClientRestartNotice,
} from "@/contexts/ClientRestartContext";
import { DesktopAppRestartHost } from "@/components/shell/DesktopAppRestartHost";
import { desktopAppApi } from "@/lib/api/desktopApp";
import {
  dismissDesktopRestartRequest,
  setSkipDesktopRestartConfirm,
} from "@/utils/desktopRestartToast";
import { renderWithQueryClient } from "../utils/testQueryClient";

const click = async (name: string) =>
  fireEvent.click(await screen.findByRole("button", { name }));
function fixture(installed = true) {
  const acknowledge = vi.fn();
  const restart = vi
    .spyOn(desktopAppApi, "restart")
    .mockResolvedValue(undefined);
  vi.spyOn(desktopAppApi, "getStatus").mockResolvedValue({
    installed,
    supported: true,
    running: true,
    displayName: "Codex",
  });
  let show!: ReturnType<typeof useClientRestartNotice>;
  function Capture() {
    show = useClientRestartNotice();
    return null;
  }
  renderWithQueryClient(
    <ClientRestartProvider>
      <Capture />
      <DesktopAppRestartHost />
    </ClientRestartProvider>,
  );
  const switchCard = (name: string, cb = acknowledge) =>
    act(() => {
      show({ app: "codex", provider: name, onAcknowledged: cb });
    });
  switchCard("first");
  return { acknowledge, restart, switchCard };
}

afterEach(() => {
  cleanup();
  dismissDesktopRestartRequest();
  setSkipDesktopRestartConfirm(false);
  vi.restoreAllMocks();
});
describe("provider restart notice", () => {
  it("keeps the acknowledgment after cancellation and after an unsuccessful restart", async () => {
    const { acknowledge, restart } = fixture();
    await click("appPage.desktopApp.restartApp");
    await click("common.cancel");
    expect(restart).not.toHaveBeenCalled();
    restart.mockRejectedValueOnce(new Error("fixture failure"));
    await click("appPage.desktopApp.restartApp");
    await click("appPage.desktopApp.confirmRestart");
    await screen.findByText("providerRestartNotice.restarted");
    expect(acknowledge).not.toHaveBeenCalled();
    await click("providerRestartNotice.restarted");
    expect(acknowledge).toHaveBeenCalledTimes(1);
  });
  it.each([false, true])(
    "runs a recheck only after a successful desktop restart with skip=%s",
    async (skip) => {
      setSkipDesktopRestartConfirm(skip);
      const { acknowledge, restart } = fixture();
      await click("appPage.desktopApp.restartApp");
      if (!skip) {
        expect(restart).not.toHaveBeenCalled();
        await click("appPage.desktopApp.confirmRestart");
      }
      await waitFor(() => expect(acknowledge).toHaveBeenCalledTimes(1));
      expect(restart).toHaveBeenCalledWith("codex");
      expect(screen.queryByText("providerRestartNotice.restarted")).toBeNull();
    },
  );
  it("does not dismiss a newer notice while the previous restart finishes", async () => {
    const { restart, acknowledge, switchCard } = fixture();
    let done!: () => void;
    restart.mockReturnValueOnce(
      new Promise<void>((resolve) => {
        done = resolve;
      }),
    );
    await click("appPage.desktopApp.restartApp");
    await click("appPage.desktopApp.confirmRestart");
    const latest = vi.fn();
    switchCard("next", latest);
    await act(async () => done());
    await click("providerRestartNotice.restarted");
    expect(acknowledge).not.toHaveBeenCalled();
    expect(latest).toHaveBeenCalledTimes(1);
  });
  it("keeps manual acknowledgment available for CLI-only installs", async () => {
    const { acknowledge, restart } = fixture(false);
    await screen.findByText("providerRestartNotice.restarted");
    expect(screen.queryByText("appPage.desktopApp.restartApp")).toBeNull();
    await click("providerRestartNotice.restarted");
    expect(restart).not.toHaveBeenCalled();
    expect(acknowledge).toHaveBeenCalledTimes(1);
  });
});
