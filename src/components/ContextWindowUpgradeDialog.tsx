import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { useSettingsQuery } from "@/lib/query";
import { toast } from "@/lib/toast";
import type { Settings } from "@/types";
import { useNewLayoutNoticePending } from "./shell/NewLayoutDialog";
import { Button } from "./ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "./ui/dialog";

export function contextWindowUpgradePending(settings?: Settings) {
  const status = settings?.localMigrations?.contextWindowV1;
  return (
    status === "pending" ||
    status === "applying" ||
    (typeof status === "object" && status !== null && "offered" in status)
  );
}

export function ContextWindowUpgradeDialog() {
  const { t } = useTranslation();
  const { data: settings } = useSettingsQuery();
  const layoutPending = useNewLayoutNoticePending(settings);
  const ready = settings?.firstRunNoticeConfirmed && layoutPending === false;
  const resuming = settings?.localMigrations?.contextWindowV1 === "applying";
  const client = useQueryClient();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!ready) return;
    let disposed = false;
    const check = async () => {
      if (document.hidden) return;
      document.removeEventListener("visibilitychange", check);
      try {
        const pending = await invoke<boolean>("context_window_upgrade", {
          action: "check",
        });
        if (disposed) return;
        if (pending) {
          setOpen(true);
        } else {
          if (resuming)
            void client.invalidateQueries({ queryKey: ["providers"] });
          await client.invalidateQueries({ queryKey: ["settings"] });
        }
      } catch {
        if (disposed) return;
        if (resuming) {
          setFailed(true);
          setOpen(true);
        } else {
          toast.error(t("contextUpgrade.failed"));
        }
      }
    };
    document.addEventListener("visibilitychange", check);
    void check();
    return () => {
      disposed = true;
      document.removeEventListener("visibilitychange", check);
    };
  }, [ready, resuming, client, t]);

  const decide = async (action: "apply" | "later" | "decline") => {
    if (busy) return;
    setBusy(true);
    try {
      await invoke("context_window_upgrade", { action });
      setOpen(false);
      if (action === "apply") {
        toast.success(t("contextUpgrade.applied"));
        void client.invalidateQueries({ queryKey: ["providers"] });
      }
      await client.invalidateQueries({ queryKey: ["settings"] });
    } catch {
      setFailed(action === "apply");
      toast.error(t("contextUpgrade.failed"));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (next || busy) return;
        if (failed) setOpen(false);
        else void decide("later");
      }}
    >
      <DialogContent zIndex="top" className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("contextUpgrade.title")}</DialogTitle>
        </DialogHeader>
        <DialogDescription className="px-6 py-5 leading-relaxed">
          {t(failed ? "contextUpgrade.failed" : "contextUpgrade.body")}
        </DialogDescription>
        <DialogFooter>
          {failed ? (
            <Button
              variant="outline"
              disabled={busy}
              onClick={() => setOpen(false)}
            >
              {t("common.close")}
            </Button>
          ) : (
            <>
              <Button
                variant="outline"
                disabled={busy}
                onClick={() => void decide("decline")}
              >
                {t("contextUpgrade.decline")}
              </Button>
              <Button
                variant="outline"
                disabled={busy}
                onClick={() => void decide("later")}
              >
                {t("contextUpgrade.later")}
              </Button>
            </>
          )}
          <Button disabled={busy} onClick={() => void decide("apply")}>
            {t(failed ? "common.retry" : "contextUpgrade.apply")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
