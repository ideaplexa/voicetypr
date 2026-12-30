import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { Toaster, toast } from "sonner";
import { expect, it, vi } from "vitest";
import { useWritingSettings } from "@/state/writingSettings";
import { AppRulesCard } from "@/components/polish/AppRulesCard";
import { defaultWritingSettings, mergeWritingSettings, type AppFormattingRule } from "@/types/writing";

const rules: AppFormattingRule[] = [
  { app_name: "Slack", preset: "Message", enabled: true, press_enter: false, delivery_mode: "text" },
  { app_name: "Cursor", preset: "Code", enabled: false, press_enter: true, delivery_mode: "text" },
];

function StatefulRules({ change }: { change: Parameters<typeof AppRulesCard>[0]["onWritingSettingsChange"] }) {
  const [current, setCurrent] = useState(rules);
  return <AppRulesCard
    rules={current}
    modeAvailable={() => true}
    onWritingSettingsChange={(patch) => {
      if (patch.app_formatting_rules) setCurrent(patch.app_formatting_rules);
      change(patch);
    }}
  />;
}

function renderRules(change = vi.fn(), overrides: Partial<Parameters<typeof AppRulesCard>[0]> = {}) {
  render(<AppRulesCard
    rules={rules}
    onWritingSettingsChange={change}
    modeAvailable={() => true}
    {...overrides}
  />);
  return change;
}

async function expand(name: string) {
  await userEvent.setup().click(screen.getByRole("button", { name: new RegExp(name) }));
}

it("renders compact one-line branded app rows until one is expanded", async () => {
  const { container } = render(<AppRulesCard rules={rules} onWritingSettingsChange={vi.fn()} modeAvailable={() => true} />);
  expect(container.querySelector('[data-brand="app-slack"]')).toBeTruthy();
  expect(container.querySelector('[data-brand="app-cursor"]')).toBeTruthy();
  expect(screen.getByRole("button", { name: /Slack · Message/ })).toBeTruthy();
  expect(screen.getByRole("button", { name: /Cursor · Code · Paused/ })).toBeTruthy();
  expect(screen.queryByRole("combobox", { name: "App or website 1" })).toBeNull();

  await expand("Slack");
  expect(screen.getByRole("combobox", { name: "App or website 1" })).toHaveValue("Slack");
  expect(screen.queryByRole("combobox", { name: "App or website 2" })).toBeNull();
});

it("retains app editing, style selection, enable and delete behavior inside the expanded row", async () => {
  const change = renderRules();
  const user = userEvent.setup();
  await expand("Slack");
  const target = screen.getByRole("combobox", { name: "App or website 1" });
  fireEvent.change(target, { target: { value: "Mail" } });
  expect(change).not.toHaveBeenCalled();
  fireEvent.blur(target);
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], app_name: "Mail" }, rules[1]] });
  await user.click(screen.getByRole("combobox", { name: "Style for Slack" }));
  await user.click(await screen.findByRole("option", { name: "Writing" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], preset: "Writing", style_mode: "custom" }, rules[1]] });
  await user.click(screen.getByRole("switch", { name: "Enable Slack style" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], enabled: false }, rules[1]] });
  await user.click(screen.getByRole("button", { name: "Delete Slack style" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [rules[1]] });
});

it("saves a new rule only once its app is chosen", async () => {
  const change = renderRules();
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Add app rule" }));
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  await user.click(screen.getByRole("button", { name: "Add app rule" }));
  expect(change).not.toHaveBeenCalled();
  expect(screen.getByRole("combobox", { name: "App or website 3" })).toHaveFocus();
  await user.keyboard("Mail{Enter}");
  expect(change).toHaveBeenCalledExactlyOnceWith({
    app_formatting_rules: [...rules, { app_name: "Mail", preset: "CleanDictation", style_mode: "automatic", enabled: true, press_enter: false, delivery_mode: "text" }],
  });
});

it("opens the rule an app already has instead of adding a second one", async () => {
  const change = renderRules();
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Add app rule" }));
  await user.keyboard("slack{Enter}");
  expect(change).not.toHaveBeenCalled();
  expect(screen.getByRole("button", { name: /Slack · Message/ })).toHaveAttribute("aria-expanded", "true");
});

it("picks a suggestion with the arrow keys", async () => {
  const change = renderRules();
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Add app rule" }));
  const field = screen.getByRole("combobox", { name: "App or website 3" });
  await user.keyboard("{ArrowDown}");
  const options = await screen.findAllByRole("option");
  expect(field).toHaveFocus();
  expect(field).toHaveAttribute("aria-activedescendant", options[0].id);
  await user.keyboard("{ArrowDown}{Enter}");
  expect(change).toHaveBeenCalledExactlyOnceWith({
    app_formatting_rules: [...rules, expect.objectContaining({ app_name: "claude.ai" })],
  });
});

it("brings a deleted rule back on Undo", async () => {
  toast.dismiss();
  useWritingSettings.setState({ settings: { ...defaultWritingSettings, app_formatting_rules: rules }, loaded: false });
  function Stored() {
    const settings = useWritingSettings((state) => state.settings);
    const update = useWritingSettings((state) => state.update);
    return <AppRulesCard rules={settings.app_formatting_rules} onWritingSettingsChange={update} modeAvailable={() => true} />;
  }
  render(<><Stored /><Toaster /></>);
  await expand("Slack");
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Delete Slack style" }));
  expect(screen.queryByRole("button", { name: /Slack · Message/ })).toBeNull();
  const notices = await screen.findAllByRole("button", { name: "Undo" });
  await user.click(notices[0]);
  expect(useWritingSettings.getState().settings.app_formatting_rules).toEqual(rules);
});

it("preserves audio clip delivery and Enter-after-pasting controls", async () => {
  const change = renderRules();
  const user = userEvent.setup();
  await expand("Slack");
  expect(screen.getByRole("combobox", { name: "Style for Slack" })).toBeInTheDocument();
  const delivery = screen.getByRole("group", { name: "Delivery for Slack" });
  await user.click(within(delivery).getByRole("button", { name: "Send audio clip" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], delivery_mode: "audio_clip" }, rules[1]] });
  await user.click(screen.getByRole("switch", { name: "Press Enter after pasting in Slack" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], press_enter: true }, rules[1]] });
});

it("hides the style picker in audio mode while keeping delivery and Enter controls", async () => {
  const change = vi.fn();
  render(<AppRulesCard
    rules={[{ ...rules[0], delivery_mode: "audio_clip" }]}
    onWritingSettingsChange={change}
    modeAvailable={() => true}
  />);
  await expand("Slack");
  expect(screen.queryByRole("combobox", { name: "Style for Slack" })).toBeNull();
  expect(screen.getByText("Skips transcription and pastes your voice clip.")).toBeTruthy();
  const delivery = screen.getByRole("group", { name: "Delivery for Slack" });
  await userEvent.setup().click(within(delivery).getByRole("button", { name: "Dictate text" }));
  expect(change).toHaveBeenLastCalledWith({ app_formatting_rules: [{ ...rules[0], delivery_mode: "text" }] });
});


it("normalizes pasted website URLs in an app rule", async () => {
  const change = vi.fn();
  render(<StatefulRules change={change} />);
  await expand("Slack");
  const field = screen.getByRole("combobox", { name: "App or website 1" });
  fireEvent.change(field, { target: { value: "https://www.mail.google.com/mail/u/0/?x=1#inbox" } });
  fireEvent.blur(field);
  expect(change).toHaveBeenLastCalledWith({
    app_formatting_rules: [{ ...rules[0], app_name: "mail.google.com" }, rules[1]],
  });
});

it("lets a common website be picked as an app-rule target", async () => {
  const change = renderRules();
  const user = userEvent.setup();
  await expand("Slack");
  await user.click(screen.getByRole("button", { name: "App or website 1 suggestions" }));
  await user.click(await screen.findByRole("option", { name: /app\.slack\.com/ }));
  expect(change).toHaveBeenLastCalledWith({
    app_formatting_rules: [{ ...rules[0], app_name: "app.slack.com" }, rules[1]],
  });
});

it("disables every expanded app-rule control while settings are unavailable", async () => {
  renderRules(vi.fn(), { disabled: true });
  expect(screen.getByRole("button", { name: /Slack · Message/ })).toBeDisabled();
});

it("keeps website-domain rules on text delivery and explains why clips are unavailable", async () => {
  const change = vi.fn();
  render(<AppRulesCard
    rules={[{ ...rules[0], app_name: "mail.google.com", delivery_mode: "audio_clip" }]}
    onWritingSettingsChange={change}
    modeAvailable={() => true}
  />);
  await expand("mail.google.com");
  const delivery = screen.getByRole("group", { name: "Delivery for mail.google.com" });
  const audio = within(delivery).getByRole("button", { name: "Send audio clip" });
  expect(audio).toBeDisabled();
  expect(screen.getByText("Voice clips apply to desktop apps.")).toBeTruthy();
  await userEvent.setup().click(audio);
  expect(change).not.toHaveBeenCalled();
});

it("never persists a half-typed or rejected URL-shaped target", async () => {
  const change = vi.fn();
  render(<StatefulRules change={change} />);
  await expand("Slack");
  const field = screen.getByRole("combobox", { name: "App or website 1" });
  fireEvent.change(field, { target: { value: "https://localhost/private?token=example" } });
  expect(change).not.toHaveBeenCalled();
  fireEvent.blur(field);
  expect(change).not.toHaveBeenCalled();
});

it("typing a partial query and opening suggestions does not commit the half-typed text", async () => {
  const change = vi.fn();
  const user = userEvent.setup();
  render(<StatefulRules change={change} />);
  await expand("Slack");
  const field = screen.getByRole("combobox", { name: "App or website 1" });
  await user.clear(field);
  await user.type(field, "sla");
  await user.click(screen.getByRole("button", { name: "App or website 1 suggestions" }));
  expect(change).not.toHaveBeenCalled();
  const option = await screen.findByRole("option", { name: /app\.slack\.com/ });
  await user.click(option);
  expect(change).toHaveBeenCalledTimes(1);
  expect(change).toHaveBeenLastCalledWith({
    app_formatting_rules: [{ ...rules[0], app_name: "app.slack.com" }, rules[1]],
  });
});

it("offers Automatic first and keeps a Clean fallback preset when it is chosen", async () => {
  const change = renderRules();
  const user = userEvent.setup();
  await expand("Slack");
  await user.click(screen.getByRole("combobox", { name: "Style for Slack" }));
  const options = await screen.findAllByRole("option");
  expect(options[0]).toHaveTextContent("Automatic (match app)");
  await user.click(options[0]);
  expect(change).toHaveBeenLastCalledWith({
    app_formatting_rules: [{ ...rules[0], preset: "CleanDictation", style_mode: "automatic" }, rules[1]],
  });
});

it("labels an automatic rule and makes a chosen Clean style explicit", async () => {
  const change = vi.fn();
  render(<AppRulesCard
    rules={[{ ...rules[0], preset: "CleanDictation", style_mode: "automatic" }]}
    onWritingSettingsChange={change}
    modeAvailable={() => true}
  />);
  const user = userEvent.setup();
  expect(screen.getByRole("button", { name: /Slack · Automatic/ })).toBeTruthy();
  await expand("Slack");
  await user.click(screen.getByRole("combobox", { name: "Style for Slack" }));
  await user.click(await screen.findByRole("option", { name: "Clean" }));
  expect(change).toHaveBeenLastCalledWith({
    app_formatting_rules: [{ ...rules[0], preset: "CleanDictation", style_mode: "custom" }],
  });
});

it("saves a legacy rule without a style mode until its style is changed", async () => {
  const change = vi.fn();
  render(<StatefulRules change={change} />);
  await expand("Slack");
  await userEvent.setup().click(screen.getByRole("switch", { name: "Press Enter after pasting in Slack" }));
  const saved: AppFormattingRule[] = change.mock.lastCall?.[0].app_formatting_rules;
  const reloaded = mergeWritingSettings(JSON.parse(JSON.stringify({ app_formatting_rules: saved })));
  expect(reloaded.app_formatting_rules[0]).toEqual({ ...rules[0], press_enter: true });
  expect(reloaded.app_formatting_rules[0]).not.toHaveProperty("style_mode");
});
