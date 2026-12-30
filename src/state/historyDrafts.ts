import { create } from "zustand";

/**
 * Unsaved History edits by entry id. They outlive the detail pane, so picking
 * another entry, a new dictation or another screen never throws one away.
 * Memory only: nothing here is written to disk.
 */
interface HistoryDrafts {
  drafts: Record<string, string>;
  setDraft: (id: string, text: string) => void;
  dropDraft: (id: string) => void;
  dropAll: () => void;
}

export const useHistoryDrafts = create<HistoryDrafts>((set) => ({
  drafts: {},
  setDraft: (id, text) => set((state) => ({ drafts: { ...state.drafts, [id]: text } })),
  dropDraft: (id) =>
    set((state) => {
      if (!(id in state.drafts)) return state;
      const { [id]: _dropped, ...drafts } = state.drafts;
      return { drafts };
    }),
  dropAll: () => set({ drafts: {} }),
}));
