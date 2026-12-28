import { TranscriptionHistory } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useState, useMemo, useCallback, useDeferredValue, useEffect } from "react";
import { getModelDisplayName } from "@/lib/model-display";
import { createLogger } from "@/lib/logger";
import { sourceLabel } from "./recentRecordingsHelpers";
import { parseHistoryDate } from "@/lib/history-date";
import { appDisplayName, newestAppPaths } from "@/lib/appDisplayName";
import { useRecentRecordingsActions } from "./useRecentRecordingsActions";

const log = createLogger("recordings");

const DAY_GROUP = new Intl.DateTimeFormat("en-US", {
  weekday: "long",
  month: "short",
  day: "numeric",
});
const DAY_GROUP_WITH_YEAR = new Intl.DateTimeFormat("en-US", {
  weekday: "long",
  month: "short",
  day: "numeric",
  year: "numeric",
});

interface RecordingVerificationResult {
  id: string;
  filename: string;
  checked: boolean;
  exists: boolean;
}

interface IndexedHistoryEntry {
  appName: string;
  item: TranscriptionHistory;
  date: Date | null;
  time: number;
  dayTime: number | null;
  textLower: string;
  appLower: string;
  sourceLower: string;
  modelLower: string;
  modelDisplayLower: string;
}

export function useRecordingVerification({
  selectedId,
  history,
}: {
  selectedId: string | null;
  history: TranscriptionHistory[];
}) {
  const [result, setResult] = useState<RecordingVerificationResult | null>(null);
  const selected = useMemo(
    () => (selectedId ? history.find((item) => item.id === selectedId) : undefined),
    [selectedId, history],
  );
  const selectedItemId = selected?.id;
  const selectedFilename = selected?.recording_file;

  useEffect(() => {
    if (!selectedItemId || !selectedFilename) return;
    let cancelled = false;

    void (async () => {
      try {
        const exists = await invoke<boolean>("check_recording_exists", {
          filename: selectedFilename,
        });
        if (!cancelled) {
          setResult({ id: selectedItemId, filename: selectedFilename, checked: true, exists });
        }
      } catch {
        log.error("Failed to verify saved recording availability");
        if (!cancelled) {
          setResult({
            id: selectedItemId,
            filename: selectedFilename,
            checked: false,
            exists: false,
          });
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [selectedItemId, selectedFilename]);

  const matches = Boolean(
    selectedFilename && result?.id === selectedItemId && result?.filename === selectedFilename,
  );
  return {
    verified: Boolean(matches && result?.checked && result.exists),
    checked: Boolean(matches && result?.checked),
  };
}

export function useRecentRecordings({
  history,
  onHistoryUpdate,
}: {
  history: TranscriptionHistory[];
  onHistoryUpdate?: () => void;
}) {
  const [searchQuery, setSearchQuery] = useState("");
  const deferredSearchQuery = useDeferredValue(searchQuery);
  const [sourceFilter, setSourceFilter] = useState("all");
  const [appFilter, setAppFilter] = useState("all");
  const [dateFilter, setDateFilter] = useState("all");
  const [showOriginalIds, setShowOriginalIds] = useState<Set<string>>(new Set());
  const [visibleCount, setVisibleCount] = useState(60);
  const actions = useRecentRecordingsActions({ history, onHistoryUpdate });

  // Reset the visible page whenever the result set changes — adjusted during
  // render instead of a synchronous setState in an effect.
  const filterKey = `${deferredSearchQuery}\u0000${sourceFilter}\u0000${dateFilter}\u0000${appFilter}`;
  const [lastFilterKey, setLastFilterKey] = useState(filterKey);
  if (lastFilterKey !== filterKey) {
    setLastFilterKey(filterKey);
    setVisibleCount(60);
  }

  const distinctAppNames = useMemo(() => {
    const names = new Set<string>();
    for (const item of history) {
      const app = item.writing?.context_hint?.app_name;
      if (app) names.add(appDisplayName(app));
    }
    return [...names].sort();
  }, [history]);

  const appPaths = useMemo(() => newestAppPaths(history), [history]);

  // Precompute parsed timestamps, lowercase search strings, and descending sort
  // order once per history array so search keystrokes never re-parse or re-sort.
  const indexedHistory = useMemo<IndexedHistoryEntry[]>(() => {
    return history
      .map((item) => {
        const parsed = parseHistoryDate(item.timestamp);
        const dayDate = parsed ? new Date(parsed) : null;
        dayDate?.setHours(0, 0, 0, 0);
        const appName = appDisplayName(item.writing?.context_hint?.app_name ?? "");
        return {
          item,
          date: dayDate,
          time: parsed ? parsed.getTime() : -Infinity,
          dayTime: dayDate ? dayDate.getTime() : null,
          textLower: item.text.toLowerCase(),
          appName,
          appLower: appName.toLowerCase(),
          sourceLower: sourceLabel(item.writing?.source).toLowerCase(),
          modelLower: item.model ? item.model.toLowerCase() : "",
          modelDisplayLower: item.model ? (getModelDisplayName(item.model) ?? "").toLowerCase() : "",
        };
      })
      .sort((a, b) => (a.time === b.time ? 0 : b.time - a.time));
  }, [history]);

  const structuralHistory = useMemo(() => {
    if (sourceFilter === "all" && appFilter === "all" && dateFilter === "all") {
      return indexedHistory;
    }
    const todayBase = new Date();
    todayBase.setHours(0, 0, 0, 0);
    const todayTime = todayBase.getTime();
    const sevenDaysAgo = new Date(todayBase);
    sevenDaysAgo.setDate(sevenDaysAgo.getDate() - 6);
    const sevenDaysAgoTime = sevenDaysAgo.getTime();

    return indexedHistory.filter((entry) => {
      if (sourceFilter !== "all") {
        const src = entry.item.writing?.source;
        if (sourceFilter === "desktop_recording" && src !== "desktop_recording") return false;
        if (sourceFilter === "audio_file" && src !== "audio_file" && src !== "audio_bytes") {
          return false;
        }
        if (sourceFilter === "remote_server" && src !== "remote_server") return false;
        if (sourceFilter === "cli" && src !== "cli") return false;
      }

      if (appFilter !== "all" && entry.appName !== appFilter) {
        return false;
      }

      if (dateFilter !== "all") {
        if (entry.dayTime === null) return false;
        if (dateFilter === "today" && entry.dayTime !== todayTime) return false;
        if (dateFilter === "last7" && entry.dayTime < sevenDaysAgoTime) return false;
      }

      return true;
    });
  }, [indexedHistory, sourceFilter, appFilter, dateFilter]);

  const filteredEntries = useMemo(() => {
    const q = deferredSearchQuery.trim().toLowerCase();
    if (!q) return structuralHistory;
    return structuralHistory.filter(
      (entry) =>
        entry.textLower.includes(q) ||
        entry.appLower.includes(q) ||
        entry.sourceLower.includes(q) ||
        entry.modelLower.includes(q) ||
        entry.modelDisplayLower.includes(q),
    );
  }, [structuralHistory, deferredSearchQuery]);

  const filteredHistory = useMemo(
    () => filteredEntries.map((entry) => entry.item),
    [filteredEntries],
  );

  const groupedHistory = useMemo(() => {
    const groups: Record<string, TranscriptionHistory[]> = {};
    const today = new Date();
    today.setHours(0, 0, 0, 0);
    const todayTime = today.getTime();
    const todayYear = today.getFullYear();
    const yesterday = new Date(today);
    yesterday.setDate(yesterday.getDate() - 1);
    const yesterdayTime = yesterday.getTime();

    const limit = Math.min(filteredEntries.length, visibleCount);
    for (let i = 0; i < limit; i++) {
      const { item, date: itemDate, dayTime } = filteredEntries[i];
      let groupKey: string;
      if (!itemDate || dayTime === null) {
        groupKey = "Unknown date";
      } else if (dayTime === todayTime) {
        groupKey = "Today";
      } else if (dayTime === yesterdayTime) {
        groupKey = "Yesterday";
      } else {
        groupKey = (itemDate.getFullYear() !== todayYear ? DAY_GROUP_WITH_YEAR : DAY_GROUP).format(
          itemDate,
        );
      }
      if (!groups[groupKey]) {
        groups[groupKey] = [];
      }
      groups[groupKey].push(item);
    }

    return groups;
  }, [filteredEntries, visibleCount]);

  const toggleShowOriginal = useCallback((id: string) => {
    setShowOriginalIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }, []);

  const clearFilters = useCallback(() => {
    setSearchQuery("");
    setSourceFilter("all");
    setAppFilter("all");
    setDateFilter("all");
  }, []);

  return {
    searchQuery,
    setSearchQuery,
    sourceFilter,
    setSourceFilter,
    appFilter,
    setAppFilter,
    dateFilter,
    setDateFilter,
    distinctAppNames,
    appPaths,
    filteredHistory,
    groupedHistory,
    visibleCount,
    setVisibleCount,
    reTranscribingIds: actions.reTranscribingIds,
    reTranscribingModels: actions.reTranscribingModels,
    showOriginalIds,
    toggleShowOriginal,
    clearFilters,
    handleShowInFolder: actions.handleShowInFolder,
    handleReTranscribe: actions.handleReTranscribe,
    handleDelete: actions.handleDelete,
    handleClearAll: actions.handleClearAll,
    handleExport: actions.handleExport,
    handleExportText: actions.handleExportText,
  };
}
