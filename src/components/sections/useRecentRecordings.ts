import { TranscriptionHistory } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useState, useMemo, useCallback, useEffect } from "react";
import { getModelDisplayName } from "@/lib/model-display";
import { createLogger } from "@/lib/logger";
import { applyHistoryFilters, sourceLabel } from "./recentRecordingsHelpers";
import { parseHistoryDate } from "@/lib/history-date";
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

  useEffect(() => {
    const item = selectedId ? history.find((entry) => entry.id === selectedId) : undefined;
    const filename = item?.recording_file;
    if (!item || !filename) return;
    let cancelled = false;

    void (async () => {
      try {
        const exists = await invoke<boolean>("check_recording_exists", { filename });
        if (!cancelled) {
          setResult({ id: item.id, filename, checked: true, exists });
        }
      } catch {
        log.error("Failed to verify saved recording availability");
        if (!cancelled) {
          setResult({ id: item.id, filename, checked: false, exists: false });
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [selectedId, history]);

  const matches = Boolean(
    selected?.recording_file &&
      result?.id === selected.id &&
      result.filename === selected.recording_file,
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
  const [sourceFilter, setSourceFilter] = useState("all");
  const [appFilter, setAppFilter] = useState("all");
  const [dateFilter, setDateFilter] = useState("all");
  const [showOriginalIds, setShowOriginalIds] = useState<Set<string>>(new Set());
  const [visibleCount, setVisibleCount] = useState(60);
  const actions = useRecentRecordingsActions({ history, onHistoryUpdate });

  // Reset the visible page whenever the result set changes — adjusted during
  // render instead of a synchronous setState in an effect.
  const filterKey = `${searchQuery}\u0000${sourceFilter}\u0000${dateFilter}\u0000${appFilter}`;
  const [lastFilterKey, setLastFilterKey] = useState(filterKey);
  if (lastFilterKey !== filterKey) {
    setLastFilterKey(filterKey);
    setVisibleCount(60);
  }

  const distinctAppNames = useMemo(() => {
    const names = new Set<string>();
    for (const item of history) {
      const app = item.writing?.context_hint?.app_name;
      if (app) names.add(app);
    }
    return [...names].sort();
  }, [history]);

  const filteredHistory = useMemo(() => {
    const structural = applyHistoryFilters(history, sourceFilter, appFilter, dateFilter)
      .map((item) => ({ item, time: parseHistoryDate(item.timestamp)?.getTime() ?? -Infinity }))
      .sort((a, b) => (a.time === b.time ? 0 : b.time - a.time))
      .map(({ item }) => item);
    if (!searchQuery.trim()) return structural;
    const q = searchQuery.trim().toLowerCase();
    return structural.filter(
      (item) =>
        item.text.toLowerCase().includes(q) ||
        (item.writing?.context_hint?.app_name?.toLowerCase().includes(q) ?? false) ||
        sourceLabel(item.writing?.source).toLowerCase().includes(q) ||
        (item.model && item.model.toLowerCase().includes(q)) ||
        (item.model && (getModelDisplayName(item.model) ?? "").toLowerCase().includes(q)),
    );
  }, [history, searchQuery, sourceFilter, appFilter, dateFilter]);

  const groupedHistory = useMemo(() => {
    const groups: Record<string, TranscriptionHistory[]> = {};
    const today = new Date();
    today.setHours(0, 0, 0, 0);
    const yesterday = new Date(today);
    yesterday.setDate(yesterday.getDate() - 1);

    filteredHistory.slice(0, visibleCount).forEach((item) => {
      const itemDate = parseHistoryDate(item.timestamp);
      itemDate?.setHours(0, 0, 0, 0);

      let groupKey: string;
      if (!itemDate) {
        groupKey = "Unknown date";
      } else if (itemDate.getTime() === today.getTime()) {
        groupKey = "Today";
      } else if (itemDate.getTime() === yesterday.getTime()) {
        groupKey = "Yesterday";
      } else {
        groupKey = (
          itemDate.getFullYear() !== today.getFullYear() ? DAY_GROUP_WITH_YEAR : DAY_GROUP
        ).format(itemDate);
      }
      if (!groups[groupKey]) {
        groups[groupKey] = [];
      }
      groups[groupKey].push(item);
    });

    return groups;
  }, [filteredHistory, visibleCount]);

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
