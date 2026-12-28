/**
 * Product names for stored app identifiers, mirroring
 * `src-tauri/src/context_capture/app_display_name.rs`. Older History rows kept
 * Windows executable stems; this renames them for display without rewriting them.
 */
const KNOWN: Record<string, readonly string[]> = {
  "Microsoft Edge": ["msedge", "microsoft edge"],
  "Google Chrome": ["chrome", "google chrome"],
  Firefox: ["firefox", "mozilla firefox"],
  Brave: ["brave", "brave browser"],
  Arc: ["arc"],
  Vivaldi: ["vivaldi"],
  Opera: ["opera", "opera internet browser"],
  Zen: ["zen", "zen browser"],
  "VS Code": ["code", "vs code", "visual studio code"],
  "VS Code Insiders": ["code - insiders", "vs code insiders", "visual studio code - insiders"],
  Cursor: ["cursor"],
  Windsurf: ["windsurf"],
  "Windows Terminal": ["windowsterminal", "wt", "windows terminal", "windows terminal host"],
  WezTerm: ["wezterm-gui", "wezterm"],
  "PowerShell 7": ["pwsh", "powershell 7"],
  "Windows PowerShell": ["powershell", "windows powershell"],
  "Command Prompt": ["cmd", "command prompt", "windows command processor"],
  Notepad: ["notepad"],
  "Notepad++": ["notepad++"],
  "Microsoft Word": ["winword", "microsoft word"],
  "Microsoft Excel": ["excel", "microsoft excel"],
  "Microsoft PowerPoint": ["powerpnt", "microsoft powerpoint"],
  Outlook: ["olk", "outlook", "microsoft outlook"],
  "Microsoft Teams": ["ms-teams", "teams", "microsoft teams"],
  OneNote: ["onenote", "microsoft onenote"],
  Slack: ["slack"],
  Discord: ["discord"],
  WhatsApp: ["whatsapp", "whatsapp.root"],
  Telegram: ["telegram", "telegram desktop"],
  Obsidian: ["obsidian"],
  Notion: ["notion"],
  Spotify: ["spotify"],
  "File Explorer": ["explorer", "windows explorer", "file explorer"],
  "Remote Desktop": ["mstsc", "remote desktop connection", "remote desktop"],
};

const BY_ALIAS = new Map(
  Object.entries(KNOWN).flatMap(([name, aliases]) => aliases.map((alias) => [alias, name] as const)),
);

export function appDisplayName(name: string): string {
  return BY_ALIAS.get(name.trim().toLowerCase().replace(/\.exe$/, "")) ?? name;
}

interface AppHistoryEntry {
  timestamp: Date | string;
  writing?: { context_hint?: { app_name?: string; process_path?: string } };
}

/**
 * The newest known executable path per app, so rows saved without one can still
 * show that app's own icon.
 */
export function newestAppPaths(history: readonly AppHistoryEntry[]): ReadonlyMap<string, string> {
  const newest = new Map<string, { path: string; time: number }>();
  for (const item of history) {
    const hint = item.writing?.context_hint;
    if (!hint?.app_name || !hint.process_path) continue;
    const name = appDisplayName(hint.app_name);
    const time = new Date(item.timestamp).getTime() || 0;
    const known = newest.get(name);
    if (!known || time > known.time) newest.set(name, { path: hint.process_path, time });
  }
  return new Map([...newest].map(([name, { path }]) => [name, path]));
}
