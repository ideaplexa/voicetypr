import { RecordingSettings } from "../sections/RecordingSettings";

export function RecordingTab({ onOpenShortcuts }: { onOpenShortcuts?: () => void } = {}) {
  return <RecordingSettings onOpenShortcuts={onOpenShortcuts} />;
}
