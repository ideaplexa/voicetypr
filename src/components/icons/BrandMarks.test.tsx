import { render } from "@testing-library/react";
import { expect, it } from "vitest";
import { AppBrandIcon, ProviderBrandIcon, appBrandId, providerBrandId } from "./BrandMarks";

function brand(container: HTMLElement) {
  return container.querySelector("[data-brand]");
}

it("maps every AI account provider and local app provider to a distinct branded tile", () => {
  expect(providerBrandId("soniox")).toBe("soniox");
  expect(providerBrandId("deepgram")).toBe("deepgram");
  expect(providerBrandId("muse")).toBe("muse");
  expect(providerBrandId("assemblyai")).toBe("assemblyai");
  expect(providerBrandId("openai")).toBe("openai");
  expect(providerBrandId("groq")).toBe("groq");
  expect(providerBrandId("cohere")).toBe("cohere");
  expect(providerBrandId("gemini")).toBe("gemini");
  expect(providerBrandId("anthropic")).toBe("anthropic");
  expect(providerBrandId("openrouter")).toBe("openrouter");
  expect(providerBrandId("custom")).toBe("custom");
  expect(providerBrandId("claude-code")).toBe("claude-code");
  expect(providerBrandId("codex")).toBe("codex");
  expect(providerBrandId("opencode")).toBe("opencode");
  expect(providerBrandId("pi")).toBe("pi");
  expect(providerBrandId("omp")).toBe("omp");
  expect(providerBrandId("fx")).toBe("fx");
  expect(providerBrandId("agy")).toBe("agy");

  expect(providerBrandId("claude-code")).not.toBe(providerBrandId("anthropic"));
  expect(providerBrandId("codex")).not.toBe(providerBrandId("openai"));
});

it("matches destination apps case-insensitively and falls back to a clean generic tile", () => {
  expect(appBrandId("Slack")).toBe("slack");
  expect(appBrandId("com.microsoft.VSCode")).toBe("vscode");
  expect(appBrandId("iTerm2")).toBe("terminal");
  expect(appBrandId("Google Chrome")).toBe("chrome");
  expect(appBrandId("Unknown writing app")).toBe("generic-app");
  expect(appBrandId("Microsoft Edge")).toBe("browser");
  expect(appBrandId("Windows Terminal")).toBe("terminal");
  expect(appBrandId("PowerShell")).toBe("terminal");
  expect(appBrandId("Notepad")).toBe("notes");
  expect(appBrandId("Outlook")).toBe("mail");
  expect(appBrandId("VS Code")).toBe("vscode");
});

it("renders decorative icons inside consistent rounded tiles", () => {
  const { container } = render(
    <>
      <ProviderBrandIcon providerId="openai" />
      <AppBrandIcon appName="Slack" size={8} />
    </>,
  );
  const icons = Array.from(container.querySelectorAll("[data-brand]"));
  expect(icons).toHaveLength(2);
  icons.forEach((icon) => {
    expect(icon).toHaveAttribute("aria-hidden", "true");
    expect(icon).toHaveClass("rounded-[8px]", "border", "shadow-2xs");
    expect(icon?.querySelector("svg")).toBeTruthy();
  });
  expect(brand(container)).toHaveClass("size-7");
  expect(container.querySelector('[data-brand="app-slack"]')).toHaveClass("size-8");
});
