import {
  createContext,
  useCallback,
  useContext,
  useState,
  type ReactNode,
} from "react";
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
    setPending((items) => items.slice(1));
    current?.onAcknowledged?.();
  };
  const required = current && needsClientRestart(current.app);
  return (
    <ClientRestartContext.Provider value={show}>
      {children}
      <Dialog
        open={Boolean(current)}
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
