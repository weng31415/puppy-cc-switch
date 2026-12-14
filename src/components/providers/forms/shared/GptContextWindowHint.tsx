import { useTranslation } from "react-i18next";

import {
  GPT_CONTEXT_WINDOW_CAP,
  isGptModelId,
  positiveInteger,
} from "@/lib/modelMetadata";
import { cn } from "@/lib/utils";

/** 超过自动补全的保守值时提示核对服务能力，允许手动设置更大的窗口。 */
export function GptContextWindowHint({
  modelId,
  contextWindow,
  className,
}: {
  modelId: string | undefined;
  contextWindow: unknown;
  className?: string;
}) {
  const { t } = useTranslation();
  const window = positiveInteger(contextWindow);
  if (
    !modelId ||
    !isGptModelId(modelId) ||
    window === undefined ||
    window <= GPT_CONTEXT_WINDOW_CAP
  ) {
    return null;
  }
  return (
    <p className={cn("text-xs leading-relaxed text-warning-text", className)}>
      {t("providerForm.gptContextWindowHint", {
        defaultValue:
          "部分 GPT 服务的上下文窗口为 272K。请确认当前服务支持所填长度，避免请求在自动压缩前超出上限。",
      })}
    </p>
  );
}
