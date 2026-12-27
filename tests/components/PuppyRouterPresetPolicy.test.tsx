import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { showProviderPreset } from "@/config/puppyrouterPresets";
import { codebuddyProviderPresets } from "@/config/codebuddyProviderPresets";
import {
  qoderAccountPreset,
  qoderProviderPresets,
} from "@/config/qoderProviderPresets";
import { zcodeProviderPresets } from "@/config/zcodeProviderPresets";
import {
  ProviderPresetSelector,
  type PresetEntry,
} from "@/components/providers/forms/ProviderPresetSelector";

it("offers the official and PuppyRouter entries and allows manual configuration", async () => {
  const onPresetChange = vi.fn();
  const entries: PresetEntry[] = [
    {
      id: "official",
      preset: {
        name: "Official fixture",
        category: "official",
        websiteUrl: "",
        settingsConfig: {},
      },
    },
    {
      id: "sponsor",
      preset: {
        name: "Promoted fixture",
        isPartner: true,
        category: "official",
        websiteUrl: "",
        settingsConfig: {},
      },
    },
    {
      id: "third",
      preset: {
        name: "Hidden fixture",
        category: "third_party",
        websiteUrl: "",
        settingsConfig: {},
      },
    },
  ];
  render(
    <ProviderPresetSelector
      selectedPresetId={null}
      presetEntries={entries}
      onPresetChange={onPresetChange}
    />,
  );
  expect(screen.getByText("Official fixture")).toBeInTheDocument();
  expect(
    showProviderPreset({ category: "aggregator", providerType: "puppyrouter" }),
  ).toBe(true);
  expect(screen.queryByText("Hidden fixture")).toBeNull();
  expect(screen.queryByText("Promoted fixture")).toBeNull();
  await userEvent.click(
    screen.getByRole("button", {
      name: /providerPreset\.custom|自定义配置|custom config/i,
    }),
  );
  expect(onPresetChange).toHaveBeenCalledWith("custom");
});

it("keeps only the new clients' native account entries in the shipped picker", () => {
  const presets = [
    ...codebuddyProviderPresets,
    ...zcodeProviderPresets,
    ...qoderProviderPresets,
    qoderAccountPreset("global"),
    qoderAccountPreset("cn"),
  ];
  expect(presets.some((preset) => preset.isPartner)).toBe(true);
  expect(
    presets.filter(showProviderPreset).map((preset) => preset.name),
  ).toEqual(["CodeBuddy Official", "Qoder", "Qoder CN"]);
  render(
    <ProviderPresetSelector
      selectedPresetId={null}
      presetEntries={presets.map((preset, i) => ({ id: String(i), preset }))}
      onPresetChange={vi.fn()}
      onUniversalPresetSelect={vi.fn()}
    />,
  );
  expect(screen.queryByText("NewAPI")).toBeNull();
  for (const preset of presets.filter((preset) => preset.isPartner)) {
    expect(screen.queryByText(preset.name, { exact: true })).toBeNull();
  }
});
