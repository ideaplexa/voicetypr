import { useMemo } from "react";
import { useUsageStats } from "@/components/insights/useUsageStats";
import { appDisplayName } from "@/lib/appDisplayName";
import { isMacOS, isWindows } from "@/lib/platform";
import type { TranscriptionHistory } from "@/types";

/**
 * Cached icon keys per app, from the same usage stats as Insights. Those cover
 * all of History, so a row saved without a path can show its app's icon even
 * when no loaded row has one. Asked for only when such a row is loaded.
 */
export function useAppIconKeys(
  history: readonly TranscriptionHistory[],
): ReadonlyMap<string, string> {
  const needed =
    (isMacOS || isWindows) &&
    history.some((item) => {
      const hint = item.writing?.context_hint;
      return Boolean(hint?.app_name) && !hint?.process_path;
    });
  const { stats } = useUsageStats("all", needed);
  return useMemo(
    () =>
      new Map(
        (stats?.apps ?? []).flatMap((app) =>
          app.icon_key ? [[appDisplayName(app.name), app.icon_key] as const] : [],
        ),
      ),
    [stats],
  );
}
