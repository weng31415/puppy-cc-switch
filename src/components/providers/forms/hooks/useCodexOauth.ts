import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { toast } from "@/lib/toast";
import { useManagedAuth } from "./useManagedAuth";
import {
  codexLocalChatgptLogin,
  collectCodexLocalLogin,
  type CodexLoginMethod,
} from "@/lib/api/auth";

/**
 * Codex OAuth (ChatGPT Plus/Pro) 认证 hook
 *
 * 复用通用 useManagedAuth，仅指定 provider 为 "codex_oauth"
 */
export function useCodexOauth(
  loginMethod: CodexLoginMethod = "browser",
  mode: "manage" | "select" = "select",
) {
  const auth = useManagedAuth("codex_oauth", undefined, loginMethod);
  const { t } = useTranslation();
  const client = useQueryClient();
  const localLogin = useQuery({
    queryKey: ["managed-auth-status", "codex_oauth", "local"],
    queryFn: codexLocalChatgptLogin,
    enabled: mode === "manage" && auth.isStatusSuccess,
    refetchOnWindowFocus: "always",
    staleTime: 0,
    gcTime: 0,
    retry: false,
  });
  const collect = useMutation({
    mutationFn: collectCodexLocalLogin,
    onSuccess: () => {
      toast.success(t("authCenter.group.chatgptCollected"));
    },
    onError: (error) => {
      const code = error instanceof Error ? error.message : String(error);
      if (code === "codex_local_login_changed") {
        toast.error(t("authCenter.group.chatgptChanged"));
      } else if (code === "codex_account_card_failed") {
        toast.error(t("authCenter.group.chatgptCardFailed"));
      } else {
        toast.error(t("authCenter.group.chatgptCollectFailed"));
      }
    },
    onSettled: async () => {
      await Promise.all([
        client.invalidateQueries({
          queryKey: ["managed-auth-status", "codex_oauth"],
        }),
        client.invalidateQueries({ queryKey: ["providers", "codex"] }),
      ]);
    },
  });
  return {
    ...auth,
    localLogin: localLogin.isSuccess ? localLogin.data : undefined,
    collectLocalLogin: collect.mutate,
    isCollecting: collect.isPending,
  };
}
