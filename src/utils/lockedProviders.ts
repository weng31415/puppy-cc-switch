import type { Provider } from "@/types";
import type { AppId } from "@/lib/api";

export const PUPPYROUTER_PROVIDER_IDS: Record<AppId, string> = {
  claude: "universal-claude-puppyrouter",
  "claude-desktop": "universal-claude-desktop-puppyrouter",
  codex: "universal-codex-puppyrouter",
  gemini: "universal-gemini-puppyrouter",
  grokbuild: "universal-grokbuild-puppyrouter",
  opencode: "puppyrouter",
  openclaw: "puppyrouter-cloud",
  hermes: "puppyrouter-cloud",
  pi: "puppyrouter-cloud",
  mcode: "puppyrouter-cloud",
  kimi: "puppyrouter-cloud",
  dsh: "puppyrouter-cloud",
  agy: "puppyrouter-cloud",
  omp: "puppyrouter-cloud",
  copilot: "puppyrouter-cloud",
  workbuddy: "puppyrouter-cloud",
  codebuddy: "gpt-5.5",
  zcode: "puppyrouter-cloud",
  qoder: "puppyrouter-cloud",
};

const OFFICIAL_PROVIDER_IDS: Partial<Record<AppId, string>> = {
  claude: "claude-official",
  "claude-desktop": "claude-desktop-official",
  codex: "codex-official",
  gemini: "gemini-official",
  grokbuild: "grokbuild-official",
};

export function isCodexAccountCard(id?: string) {
  return (
    !!id &&
    /^codex-(?:account-[0-9a-f]{64}|official-acct-[0-9a-f]{16})$/.test(id)
  );
}

export function isPuppyRouterProvider(
  provider: Provider | undefined | null,
  appId?: AppId,
): boolean {
  if (
    !provider ||
    ((provider.id === "puppyrouter-cloud" ||
      provider.id === PUPPYROUTER_PROVIDER_IDS.codebuddy) &&
      provider.meta?.providerType !== "puppyrouter")
  )
    return false;
  if (appId) return PUPPYROUTER_PROVIDER_IDS[appId] === provider.id;
  return Object.values(PUPPYROUTER_PROVIDER_IDS).includes(provider.id);
}

export function isLockedProvider(
  provider: Provider | undefined | null,
  appId?: AppId,
): boolean {
  return Boolean(
    provider &&
      ((appId
        ? OFFICIAL_PROVIDER_IDS[appId] === provider.id
        : Object.values(OFFICIAL_PROVIDER_IDS).includes(provider.id)) ||
        isPuppyRouterProvider(provider, appId)),
  );
}

export function getLockedProviderRank(
  provider: Provider,
  appId: AppId,
): number | null {
  if (isPuppyRouterProvider(provider, appId)) return 0;
  if (OFFICIAL_PROVIDER_IDS[appId] === provider.id) return 1;
  return null;
}

/** Built-in direct switches with client-specific activation guidance. */
export function restartNoticeProvider(app: AppId, id: string): string | null {
  if (
    !["claude", "claude-desktop", "codex", "gemini", "grokbuild"].includes(app)
  )
    return null;
  if (PUPPYROUTER_PROVIDER_IDS[app] === id) return "PuppyRouter";
  if (app === "codex" && isCodexAccountCard(id)) return "ChatGPT";
  return OFFICIAL_PROVIDER_IDS[app] === id ? "Official" : null;
}
