import {
  createContext,
  useCallback,
  useContext,
  useState,
  useRef,
  type ReactNode,
} from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { appHas } from "@/config/appSpecs";
import { desktopAppApi } from "@/lib/api/desktopApp";
import {
  requestDesktopAppRestart,
  useDesktopRestartRequest,
} from "@/utils/desktopRestartToast";
import { useTranslation } from "react-i18next";
import { APP_DISPLAY_NAME } from "@/components/shell/AppGlyph";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import type { AppId } from "@/lib/api/types";
import { needsClientRestart } from "@/utils/routeSwitchNotification";

interface Notice {
  app: AppId;
  provider?: string;
  onAcknowledged?: () => void;
}

const ClientRestartContext = createContext<(notice: Notice) => boolean>(
  () => false,
);
export const useClientRestartNotice = () => useContext(ClientRestartContext);

export function ClientRestartProvider({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  const [pending, setPending] = useState<Notice[]>([]);
  const current = pending[0];
  const activeNotice = useRef<Notice | undefined>(undefined);
  activeNotice.current = current;
  const queryClient = useQueryClient();
  const request = useDesktopRestartRequest();
  const { data: desktop } = useQuery({
    queryKey: ["desktop-app-status", current?.app],
    queryFn: () => desktopAppApi.getStatus(current.app, true),
    enabled: Boolean(current && appHas(current.app, "desktopApp")),
    retry: false,
    staleTime: 0,
  });
  const show = useCallback((notice: Notice) => {
    if (
      !needsClientRestart(notice.app) &&
      !(notice.app === "claude" && notice.provider)
    )
      return false;
    setPending((items) =>
      items.some((item) => item.app === notice.app)
        ? items.map((item) =>
            item.app === notice.app
              ? {
                  ...notice,
                  onAcknowledged: notice.onAcknowledged ?? item.onAcknowledged,
                }
              : item,
          )
        : [...items, notice],
    );
    return true;
  }, []);
  const finish = () => {
    // The restart may complete after the selection has changed again.
    if (!current || activeNotice.current !== current) return;
    activeNotice.current = undefined;
    setPending((items) => (items[0] === current ? items.slice(1) : items));
    current.onAcknowledged?.();
  };
  const required = current && needsClientRestart(current.app);
  return (
    <ClientRestartContext.Provider value={show}>
      {children}
      <Dialog
        open={Boolean(current) && !request}
        onOpenChange={(open) => {
          if (!open && !required) finish();
        }}
      >
        <DialogContent
          className="max-w-md"
          zIndex="top"
          onEscapeKeyDown={(event) => {
            if (required) event.preventDefault();
          }}
        >
          {current && (
            <>
              <DialogHeader>
                <DialogTitle>
                  {t(
                    current.provider
                      ? "providerRestartNotice.title"
                      : "providerRestartNotice.configTitle",
                    { appName: APP_DISPLAY_NAME[current.app] },
                  )}
                </DialogTitle>
                <DialogDescription className="whitespace-pre-line">
                  {t(
                    current.app === "claude"
                      ? "providerRestartNotice.claude"
                      : current.provider
                        ? "providerRestartNotice.message"
                        : "providerRestartNotice.configMessage",
                    {
                      provider: current.provider,
                      appName: APP_DISPLAY_NAME[current.app],
                    },
                  )}
                </DialogDescription>
              </DialogHeader>
              <DialogFooter>
                {desktop?.supported && desktop.installed && (
                  <Button
                    variant="outline"
                    onClick={() =>
                      requestDesktopAppRestart({
                        app: current.app,
                        displayName:
                          desktop.displayName || APP_DISPLAY_NAME[current.app],
                        // Never skip the unsaved-work warning based on a cached probe.
                        running: true,
                        t,
                        queryClient,
                        onRestarted: finish,
                      })
                    }
                  >
                    {t("appPage.desktopApp.restartApp")}
                  </Button>
                )}
                <Button onClick={finish}>
                  {t(
                    required
                      ? "providerRestartNotice.restarted"
                      : "providerRestartNotice.confirm",
                  )}
                </Button>
              </DialogFooter>
            </>
          )}
        </DialogContent>
      </Dialog>
    </ClientRestartContext.Provider>
  );
}
