import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { mkdir } from "node:fs/promises";
import path from "node:path";
import process from "node:process";
import { chromium } from "playwright-core";

const chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const output = path.resolve(".tmp/ui-preview");
const arg = process.argv.indexOf("--url");
const suppliedUrl = arg >= 0 ? process.argv[arg + 1] : null;
const onlyArg = process.argv.indexOf("--only");
const only = onlyArg >= 0 ? process.argv[onlyArg + 1] : null;
if (onlyArg >= 0 && (!only || only.startsWith("--"))) {
  throw new Error("--only requires a screenshot filename substring");
}
const port = suppliedUrl ? null : await new Promise((resolve, reject) => {
  const server = createServer();
  server.once("error", reject);
  server.listen(0, "127.0.0.1", () => {
    const address = server.address();
    const selected = typeof address === "object" && address ? address.port : 0;
    server.close(() => resolve(selected));
  });
});
const baseUrl = suppliedUrl ?? `http://127.0.0.1:${port}`;
const vite = suppliedUrl ? null : spawn(process.execPath, ["node_modules/vite/bin/vite.js", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { stdio: ["ignore", "pipe", "pipe"] });
let viteLog = "";
for (const stream of [vite?.stdout, vite?.stderr]) stream?.on("data", (chunk) => { viteLog += String(chunk); });

async function waitForServer() {
  for (let attempt = 0; attempt < 100; attempt++) {
    if (vite && vite.exitCode !== null) throw new Error(`Vite exited early:\n${viteLog}`);
    try {
      const response = await fetch(`${baseUrl}/ui-preview.html`);
      if (response.ok) return;
    } catch { /* Server is starting. */ }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`Vite did not become ready:\n${viteLog}`);
}

const macScreens = [
  ["History", "history"], ["Insights", "insights"], ["Transcription", "transcription"],
  ["Polish", "polish"], ["Dictionary", "dictionary"], ["Recording", "recording"], ["Settings", "settings-general"],
  ["Help & feedback", "help"],
];
const panes = [
  ["App shortcuts", "settings-shortcuts"], ["Privacy & storage", "settings-storage"], ["Network sharing", "settings-network"],
  ["Command line", "settings-agent"], ["Troubleshooting", "settings-advanced"], ["License & account", "settings-license"],
];
const screenHeading = (page, name) => page.getByRole("heading", { level: 1, name, exact: true }).waitFor();
// Settings and its panes are lazy: the pane has content only once its chunk has rendered.
const settingsPane = (page, id) => page.locator(`[data-settings-pane="${id}"] > *`).first().waitFor();
const shouldCapture = (platform, theme, name) => !only || `${platform}-${theme}-${name}.png`.includes(only);
const errors = [];
const unknown = new Set();
const shots = [];
let browser;
let runError;
try {
  await waitForServer();
  await mkdir(output, { recursive: true });
  browser = await chromium.launch({ executablePath: chrome, headless: true, args: ["--no-sandbox"] });
  for (const platform of ["macos", "windows"]) {
    for (const theme of ["light", "dark"]) {
      for (const phase of ["promise", "trial", "try", "setup", "use", "done"]) {
        const name = `onboarding-${phase}`;
        if (!shouldCapture(platform, theme, name)) continue;
        const page = await browser.newPage({ viewport: { width: 1000, height: 680 }, deviceScaleFactor: 2 });
        page.on("pageerror", (error) => errors.push(`${platform}/${theme}/${name}: ${error.stack ?? error}`));
        page.on("console", (message) => { if (message.text().startsWith("[ui-preview] unknown command:")) unknown.add(message.text()); });
        await page.goto(`${baseUrl}/ui-preview.html?platform=${platform}&theme=${theme}&onboarding=${phase}`, { waitUntil: "networkidle" });
        await page.getByRole("progressbar", { name: "Setup progress" }).waitFor();
        await page.evaluate(() => document.fonts.ready);
        await page.screenshot({ path: path.join(output, `${platform}-${theme}-${name}.png`), animations: "disabled" });
        shots.push(`${platform}-${theme}-${name}.png`);
        await page.close();
      }
    }
  }
  for (const platform of ["macos", "windows"]) {
    for (const theme of ["light", "dark"]) {
      for (const state of ["rest", "start", "peek", "peek-nomic", "pick-polish", "pick-engine", "pick-mic", "pick-language", "start-pick",
        ...["peek", "peek-nomic", "pick-polish", "pick-engine", "pick-mic", "pick-language", "start-pick"].map(kind=>`top-anchor-${kind}`), "listening", "listening-amber", "listening-no-badge", "live", "transcribing", "polishing", "pasted", "copied", "no_permission", "error", "too_short", "nospeech", "esc-hint", "top-anchor-live", "stack3", "morph-end", "pasted-original", "finishing",
        ...["trial_ended","trial_not_started","license_check_failed","license_verify_required","no_engine","cloud_key_missing","cloud_key_rejected","soniox_storage_full","mic_permission_denied","mic_missing","mic_busy","accessibility_off","starting_up"].map(kind=>`blocked-${kind}`),
        ...["cloud_failed","network_offline","model_missing","remote_offline","integrity","no_speech","mic_dropped_empty"].map(kind=>`recovery-${kind}`),
        ...["mic_dropped","mic_silent","translate_failed","model_fallback","gpu_fallback","parakeet_preparing","send_skipped","agent_note_offer",...['timeout','rate_limited','network','guard','error'].map(reason=>`polish_skipped-${reason}`)].map(kind=>`note-${kind}`)]) {
        const name = `pill-${state}`;
        if (!shouldCapture(platform, theme, name)) continue;
        const page = await browser.newPage({ viewport: { width: 462, height: 442 }, deviceScaleFactor: 2 });
        page.on("pageerror", (error) => errors.push(`${platform}/${theme}/${name}: ${error.stack ?? error}`));
        await page.goto(`${baseUrl}/pill-preview.html?platform=${platform}&theme=${theme}&state=${state}`, { waitUntil: "networkidle" });
        await page.waitForSelector('html[data-pill-preview-ready="true"]');
        await page.evaluate(() => document.fonts.ready);
        await page.screenshot({ path: path.join(output, `${platform}-${theme}-${name}.png`), animations: "disabled" });
        shots.push(`${platform}-${theme}-${name}.png`);
        await page.close();
      }
    }
  }
  for (const platform of ["macos", "windows"]) {
    for (const theme of ["light", "dark"]) {
      for (const sidebar of ["expanded", "rail"]) {
        const screenShotName = (name) => sidebar === "rail" ? `${name}-rail` : name;
        const shouldCaptureScreen = (name) => shouldCapture(platform, theme, screenShotName(name));
        const screens = macScreens;
        const selectedPanes = panes;
        const hasShot = screens.some(([, id]) => shouldCaptureScreen(id) || (id === "insights" && ["share-card", "insights-week", "insights-month", "insights-empty"].some((shot) => shouldCaptureScreen(shot))) || (id === "history" && ["history-detail", "history-empty", "history-transcribe-file"].some((shot) => shouldCaptureScreen(shot))) || (id === "settings-general" && selectedPanes.some(([, paneId]) => shouldCaptureScreen(paneId)))) || shouldCaptureScreen("license");
        if (!hasShot) continue;
        const page = await browser.newPage({ viewport: { width: 1000, height: 680 }, deviceScaleFactor: 2 });
        page.on("pageerror", (error) => errors.push(`${platform}/${theme}: ${error.stack ?? error}`));
        page.on("console", (message) => {
          const line = message.text();
          if (line.startsWith("[ui-preview] unknown command:")) unknown.add(line);
        });
        await page.goto(`${baseUrl}/ui-preview.html?platform=${platform}&theme=${theme}&sidebar=${sidebar}`, { waitUntil: "networkidle" });
        const capture = async (name) => {
          if (!shouldCaptureScreen(name)) return;
          await page.screenshot({ path: path.join(output, `${platform}-${theme}-${screenShotName(name)}.png`), animations: "disabled" });
          shots.push(`${platform}-${theme}-${screenShotName(name)}.png`);
        };
        for (const [label, id] of screens) {
          if (await page.getByRole("dialog").count()) await page.keyboard.press("Escape");
          if (!shouldCaptureScreen(id) && !(id === "insights" && ["share-card", "insights-week", "insights-month", "insights-empty"].some((shot) => shouldCaptureScreen(shot))) && !(id === "history" && ["history-detail", "history-empty", "history-transcribe-file"].some((shot) => shouldCaptureScreen(shot))) && !(id === "settings-general" && selectedPanes.some(([, paneId]) => shouldCaptureScreen(paneId)))) continue;
          if (id === "settings-general") {
            await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "History", exact: true }).click();
          }
          await page.getByRole("navigation", { name: label === "Settings" || label === "Help & feedback" ? "Support navigation" : "Main navigation" }).getByRole("button", { name: label, exact: true }).click();
          if (id === "settings-general") await settingsPane(page, "general");
          else await screenHeading(page, label);
          await page.evaluate(() => document.fonts.ready);
          if (id === "insights") {
            await page.getByText("Words dictated", { exact: true }).waitFor();
            await page.setViewportSize({ width: 1000, height: 722 });
          }
          await capture(id);
          if (id === "insights" && shouldCaptureScreen("share-card")) {
            await page.getByRole("button", { name: "Share", exact: true }).click();
            await page.getByRole("img", { name: /Share card showing/ }).waitFor();
            await capture("share-card");
            const image = await page.getByRole("img", { name: /Share card showing/ }).getAttribute("src");
            if (image) await import("node:fs/promises").then(({ writeFile }) => writeFile(path.join(output, `${platform}-${theme}-${screenShotName("share-card-export")}.png`), Buffer.from(image.split(",")[1], "base64")));
            await page.keyboard.press("Escape");
          }
          if (id === "insights") {
            for (const [label, name] of [["Week", "insights-week"], ["Month", "insights-month"]]) {
              if (!shouldCaptureScreen(name)) continue;
              await page.getByRole("button", { name: label, exact: true }).click();
              await page.waitForTimeout(180);
              await capture(name);
            }
            if (shouldCaptureScreen("insights-empty")) {
              const emptyPage = await browser.newPage({ viewport: { width: 1000, height: 722 }, deviceScaleFactor: 2 });
              emptyPage.on("pageerror", (error) => errors.push(`${platform}/${theme}/insights-empty: ${error.stack ?? error}`));
              await emptyPage.goto(`${baseUrl}/ui-preview.html?platform=${platform}&theme=${theme}&empty=1&sidebar=${sidebar}`, { waitUntil: "networkidle" });
              await emptyPage.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "Insights", exact: true }).click();
              await emptyPage.getByText("Your stats appear after your first dictation").waitFor();
              await emptyPage.evaluate(() => document.fonts.ready);
              await emptyPage.screenshot({ path: path.join(output, `${platform}-${theme}-${screenShotName("insights-empty")}.png`), animations: "disabled" });
              shots.push(`${platform}-${theme}-${screenShotName("insights-empty")}.png`);
              await emptyPage.close();
            }
          }
          if (id === "insights") await page.setViewportSize({ width: 1000, height: 680 });
          if (sidebar === "rail" && id === "history") {
            const tooltipName = `${id}-tooltip`;
            if (shouldCaptureScreen(tooltipName)) {
              // The click that opened History left the pointer on the button; it must leave before a hover opens the tooltip.
              await page.mouse.move(500, 500);
              await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "History", exact: true }).hover();
              await page.getByRole("tooltip").waitFor();
              await capture(tooltipName);
              await page.mouse.move(500, 500);
            }
          }
          if (id === "history") {
            await capture("history-detail");
            if (shouldCaptureScreen("history-empty")) {
              const emptyPage = await browser.newPage({ viewport: { width: 1000, height: 680 }, deviceScaleFactor: 2 });
              emptyPage.on("pageerror", (error) => errors.push(`${platform}/${theme}/empty: ${error.stack ?? error}`));
              await emptyPage.goto(`${baseUrl}/ui-preview.html?platform=${platform}&theme=${theme}&empty=1&sidebar=${sidebar}`, { waitUntil: "networkidle" });
              await emptyPage.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "History", exact: true }).click();
              await screenHeading(emptyPage, "History");
              await emptyPage.evaluate(() => document.fonts.ready);
              await emptyPage.screenshot({ path: path.join(output, `${platform}-${theme}-${screenShotName("history-empty")}.png`), animations: "disabled" });
              shots.push(`${platform}-${theme}-${screenShotName("history-empty")}.png`);
              await emptyPage.close();
            }
          }
          if (id === "history" && shouldCaptureScreen("history-transcribe-file")) {
            await page.getByRole("button", { name: "Transcribe a file…" }).click();
            await page.getByRole("dialog", { name: "Transcribe a file" }).waitFor();
            await capture("history-transcribe-file");
            await page.keyboard.press("Escape");
          }
          if (id === "settings-general") {
            for (const [paneLabel, paneId] of selectedPanes) {
              if (!shouldCaptureScreen(paneId)) continue;
              await page.getByRole("navigation", { name: "Settings panes" }).getByRole("button", { name: paneLabel, exact: true }).click();
              await settingsPane(page, paneId.replace("settings-", ""));
              await capture(paneId);
            }
          }
        }
        if (shouldCaptureScreen("license")) {
          if (await page.getByRole("dialog").count()) await page.keyboard.press("Escape");
          await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "History", exact: true }).click();
          await page.getByRole("button", { name: /Pro\. Open License/ }).click();
          await settingsPane(page, "license");
          await capture("license");
        }
        await page.close();
      }
    }
  }
} catch (error) {
  runError = error;
  const message = error instanceof Error ? error.message : String(error);
  console.error(`UI preview failed: ${message.includes("SIGABRT") ? "Installed Chrome exited with SIGABRT before opening a page" : message.split("\n")[0]}`);
} finally {
  await browser?.close();
  vite?.kill("SIGTERM");
  console.log(`Screenshots (${shots.length}): ${shots.join(", ")}`);
  console.log(shots.length === 0 && runError ? "Unknown commands: not observed (no page opened)" : `Unknown commands (${unknown.size}): ${[...unknown].join(", ") || "none"}`);
  if (errors.length) console.error(`Page errors:\n${errors.join("\n")}`);
}
if (errors.length || runError) process.exitCode = 1;
