import React, {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import JsonEditor from "@/components/JsonEditor";
import type { ProviderEditorInactiveField } from "@/lib/api/providers";
import { InactiveFieldsPanel } from "./InactiveFieldsPanel";
import {
  extractCodexTopLevelInt,
  isCodexRemoteCompactionEnabled,
  removeCodexTopLevelField,
  setCodexRemoteCompaction,
  setCodexTopLevelInt,
} from "@/utils/codexConfigUtils";
import { fieldClass } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { cn } from "@/lib/utils";

interface CodexAuthSectionProps {
  value: string;
  onChange: (value: string) => void;
  onBlur?: () => void;
  error?: string;
  isProxyTakeover?: boolean;
}

/**
 * CodexAuthSection - Auth JSON editor section
 */
export const CodexAuthSection: React.FC<CodexAuthSectionProps> = ({
  value,
  onChange,
  onBlur,
  error,
  isProxyTakeover = false,
}) => {
  const { t } = useTranslation();
  const [isDarkMode, setIsDarkMode] = useState(false);

  useEffect(() => {
    setIsDarkMode(document.documentElement.classList.contains("dark"));

    const observer = new MutationObserver(() => {
      setIsDarkMode(document.documentElement.classList.contains("dark"));
    });

    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class"],
    });

    return () => observer.disconnect();
  }, []);

  const handleChange = (newValue: string) => {
    onChange(newValue);
    if (onBlur) {
      onBlur();
    }
  };

  return (
    <div className="space-y-2">
      <label
        htmlFor="codexAuth"
        className="block text-sm font-medium text-fg-1"
      >
        {t("codexConfig.authJson")}
      </label>

      <JsonEditor
        id="codexAuth"
        value={value}
        onChange={handleChange}
        placeholder={t("codexConfig.authJsonPlaceholder")}
        darkMode={isDarkMode}
        rows={3}
        showValidation={true}
        language="json"
      />

      {error && <p className="text-xs text-danger-text">{error}</p>}

      {!error && (
        <p className="text-xs text-fg-2">
          {t(
            isProxyTakeover
              ? "codexConfig.authJsonStorageHint"
              : "codexConfig.authJsonHint",
          )}
        </p>
      )}
    </div>
  );
};

interface CodexConfigSectionProps {
  value: string;
  onChange: (value: string) => void;
  providerName?: string;
  showRemoteCompaction?: boolean;
  configError?: string;
  isProxyTakeover?: boolean;
  /** 行里保存着、但不随切换生效的全局设置（值是可以照抄的 TOML）。 */
  inactiveFields?: ProviderEditorInactiveField[];
}

/**
 * CodexConfigSection - Config TOML editor section
 */
export const CodexConfigSection: React.FC<CodexConfigSectionProps> = ({
  value,
  onChange,
  providerName,
  showRemoteCompaction = true,
  configError,
  isProxyTakeover = false,
  inactiveFields = [],
}) => {
  const { t } = useTranslation();
  const [isDarkMode, setIsDarkMode] = useState(false);

  useEffect(() => {
    setIsDarkMode(document.documentElement.classList.contains("dark"));

    const observer = new MutationObserver(() => {
      setIsDarkMode(document.documentElement.classList.contains("dark"));
    });

    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class"],
    });

    return () => observer.disconnect();
  }, []);

  // Mirror value prop to local state (same pattern as CommonConfigEditor)
  const [localValue, setLocalValue] = useState(value);
  const localValueRef = useRef(value);
  useEffect(() => {
    setLocalValue(value);
    localValueRef.current = value;
  }, [value]);

  const handleLocalChange = useCallback(
    (newValue: string) => {
      if (newValue === localValueRef.current) return;
      localValueRef.current = newValue;
      setLocalValue(newValue);
      onChange(newValue);
    },
    [onChange],
  );

  const remoteCompactionEnabled = useMemo(
    () => isCodexRemoteCompactionEnabled(localValue),
    [localValue],
  );

  const handleRemoteCompactionToggle = useCallback(
    (checked: boolean) => {
      handleLocalChange(
        setCodexRemoteCompaction(
          localValueRef.current || "",
          checked,
          providerName,
        ),
      );
    },
    [handleLocalChange, providerName],
  );

  const contextWindow = extractCodexTopLevelInt(
    localValue,
    "model_context_window",
  );
  const compactLimit = extractCodexTopLevelInt(
    localValue,
    "model_auto_compact_token_limit",
  );
  const windowChoice = contextWindow?.toString() ?? "auto";

  const handleContextWindowChange = (choice: string) => {
    if (!choice || choice === windowChoice) return;
    const useDefaultLimit =
      compactLimit === undefined ||
      (contextWindow !== undefined &&
        compactLimit === Math.floor(contextWindow * 0.9));
    if (choice === "auto") {
      const toml = removeCodexTopLevelField(localValue, "model_context_window");
      handleLocalChange(
        useDefaultLimit
          ? removeCodexTopLevelField(toml, "model_auto_compact_token_limit")
          : toml,
      );
      return;
    }

    const nextWindow = Number(choice);
    let toml = setCodexTopLevelInt(
      localValue,
      "model_context_window",
      nextWindow,
    );
    // Move the linked 90% threshold with the preset. Keep a valid custom limit.
    if (useDefaultLimit || compactLimit >= nextWindow) {
      toml = setCodexTopLevelInt(
        toml,
        "model_auto_compact_token_limit",
        Math.floor(nextWindow * 0.9),
      );
    }
    handleLocalChange(toml);
  };

  const handleCompactLimitChange = (input: string) => {
    const limit = Number(input);
    if (!input) {
      handleLocalChange(
        removeCodexTopLevelField(localValue, "model_auto_compact_token_limit"),
      );
    } else if (
      /^\d+$/.test(input) &&
      Number.isSafeInteger(limit) &&
      limit > 0
    ) {
      handleLocalChange(
        setCodexTopLevelInt(
          localValue,
          "model_auto_compact_token_limit",
          limit,
        ),
      );
    }
  };

  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <label
          htmlFor="codexConfig"
          className="block text-sm font-medium text-fg-1"
        >
          {t("codexConfig.configToml")}
        </label>

        <div className="flex flex-wrap items-center justify-end gap-x-4 gap-y-1">
          {showRemoteCompaction && (
            <label
              className="inline-flex cursor-pointer items-center gap-2 text-sm text-fg-2"
              title={t("codexConfig.remoteCompactionHint")}
            >
              <input
                type="checkbox"
                checked={remoteCompactionEnabled}
                onChange={(e) => handleRemoteCompactionToggle(e.target.checked)}
                className="ui-checkbox"
              />
              {t("codexConfig.enableRemoteCompaction")}
            </label>
          )}
        </div>
      </div>

      <p className="text-xs text-fg-2">
        {t("codexConfig.keyFieldsHint", {
          defaultValue:
            "地址、Key、模型、推理档位、上下文窗口和兼容开关随供应商切换；其余是 Codex 全局设置，保存后对所有供应商生效。",
        })}
      </p>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
        <div className="inline-flex items-center gap-2 text-sm text-fg-2">
          <span>{t("codexConfig.providerContextWindow")}</span>
          <Select
            value={windowChoice}
            onValueChange={handleContextWindowChange}
          >
            <SelectTrigger
              aria-label={t("codexConfig.providerContextWindow")}
              className="h-7 w-32 px-2"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="auto">
                {t("codexConfig.contextWindowPerModel")}
              </SelectItem>
              <SelectItem value="512000">512K</SelectItem>
              <SelectItem value="1000000">1M</SelectItem>
              {contextWindow !== undefined &&
                contextWindow !== 512000 &&
                contextWindow !== 1000000 && (
                  <SelectItem value={windowChoice}>{windowChoice}</SelectItem>
                )}
            </SelectContent>
          </Select>
        </div>
        <label className="inline-flex items-center gap-2 text-sm text-fg-2">
          <span>{t("codexConfig.autoCompactLimit")}:</span>
          <input
            type="text"
            inputMode="numeric"
            pattern="[0-9]*"
            value={compactLimit ?? ""}
            placeholder={t("common.auto")}
            onChange={(e) => handleCompactLimitChange(e.target.value)}
            className={cn(fieldClass, "h-7 w-28 px-2")}
          />
        </label>
      </div>

      <JsonEditor
        id="codexConfig"
        value={localValue}
        onChange={handleLocalChange}
        placeholder=""
        darkMode={isDarkMode}
        rows={3}
        showValidation={false}
        language="javascript"
      />

      <InactiveFieldsPanel
        fields={inactiveFields}
        hint={t("codexConfig.inactiveFieldsHint", {
          defaultValue:
            "这些是旧版存进卡里的设置，现在切换不会写出去。点一下复制 TOML，需要时粘贴到上方。",
        })}
        action={{
          kind: "copy",
          copiedText: t("codexConfig.inactiveFieldCopied", {
            defaultValue: "已复制",
          }),
        }}
      />

      {configError && <p className="text-xs text-danger-text">{configError}</p>}

      {!configError && (
        <p className="text-xs text-fg-2">
          {t(
            isProxyTakeover
              ? "codexConfig.configTomlStorageHint"
              : "codexConfig.configTomlHint",
          )}
        </p>
      )}
    </div>
  );
};
