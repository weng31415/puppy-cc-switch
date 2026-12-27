import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { showProviderPreset } from "@/config/puppyrouterPresets";
import { codebuddyProviderPresets } from "@/config/codebuddyProviderPresets";
import { hermesProviderPresets } from "@/config/hermesProviderPresets";
import { PresetStepContext } from "@/components/providers/forms/presetStep";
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

it("opens the official Hermes API key form without offering a Claude login", async () => {
  const openAuthCenter = vi.fn();
  const onPresetChange = vi.fn();
  const setStep = vi.fn();
  const entries = hermesProviderPresets
    .filter(showProviderPreset)
    .map((preset) => ({ id: preset.name, preset }));
  expect(entries.map(({ id }) => id)).toEqual(["Nous Research"]);
  render(
    <PresetStepContext.Provider
      value={{
        appId: "hermes",
        step: "pick",
        setStep,
        host: document.body,
        registerSelector: () => () => undefined,
        openAuthCenter,
      }}
    >
      <ProviderPresetSelector
        selectedPresetId={null}
        presetEntries={entries}
        onPresetChange={onPresetChange}
      />
    </PresetStepContext.Provider>,
  );
  expect(screen.queryByText("providerPreset.loginWith.claude")).toBeNull();
  expect(screen.getByText("nousresearch.com")).toBeVisible();
  await userEvent.click(screen.getByText("Nous Research"));
  expect(onPresetChange).toHaveBeenCalledWith("Nous Research");
  expect(setStep).toHaveBeenCalledWith("form");
  expect(openAuthCenter).not.toHaveBeenCalled();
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
