import { listen, type UnlistenFn, type Event as TauriEvent } from "@tauri-apps/api/event";
import { createLogger } from "@/lib/logger";

const log = createLogger("events");

type EventHandler<T = unknown> = (payload: T) => void | Promise<void>;
type WindowId = "main" | "pill" | "onboarding";

interface EventRegistration {
  windowId: WindowId;
  handler: EventHandler<unknown>;
}

interface EventChannel {
  registrations: Set<EventRegistration>;
  unlisten?: UnlistenFn;
  listenPromise?: Promise<void>;
  disposed: boolean;
}

/**
 * Centralized event coordinator that multiplexes a single Tauri `listen(eventName)`
 * subscription across concurrent handlers while routing events to the right window.
 */
export class EventCoordinator {
  private static instance: EventCoordinator;
  private channels: Map<string, EventChannel> = new Map();
  private activeWindow: WindowId = "main";

  private constructor() {
    // Singleton pattern
  }

  static getInstance(): EventCoordinator {
    if (!EventCoordinator.instance) {
      EventCoordinator.instance = new EventCoordinator();
    }
    return EventCoordinator.instance;
  }

  /**
   * Set the currently active window for event routing
   */
  setActiveWindow(windowId: WindowId) {
    this.activeWindow = windowId;
    log.debug(`[EventCoordinator] Active window set to: ${windowId}`);
  }

  /**
   * Register an event handler for a specific window.
   * Multiplexes a single Tauri listener per eventName to all active registrations.
   */
  async register<T = unknown>(
    windowId: WindowId,
    eventName: string,
    handler: EventHandler<T>,
  ): Promise<UnlistenFn> {
    const registration: EventRegistration = {
      windowId,
      handler: handler as EventHandler<unknown>,
    };

    let channel = this.channels.get(eventName);
    if (!channel || channel.disposed) {
      const nextChannel: EventChannel = {
        registrations: new Set([registration]),
        disposed: false,
      };
      this.channels.set(eventName, nextChannel);

      const wrappedHandler = (event: TauriEvent<unknown>) => {
        if (nextChannel.disposed) return;
        for (const reg of Array.from(nextChannel.registrations)) {
          const shouldHandle = this.shouldWindowHandleEvent(reg.windowId, eventName);
          log.debug(
            `[EventCoordinator] Event "${eventName}" received. Window: ${reg.windowId}, Should handle: ${shouldHandle}`,
          );
          if (shouldHandle) {
            void reg.handler(event.payload);
          }
        }
      };

      nextChannel.listenPromise = listen<unknown>(eventName, wrappedHandler)
        .then((unlisten) => {
          if (nextChannel.disposed || this.channels.get(eventName) !== nextChannel) {
            unlisten();
            return;
          }
          nextChannel.unlisten = unlisten;
        })
        .catch((error) => {
          nextChannel.disposed = true;
          if (this.channels.get(eventName) === nextChannel) {
            this.channels.delete(eventName);
          }
          throw error;
        });

      channel = nextChannel;
    } else {
      channel.registrations.add(registration);
    }

    await channel.listenPromise;

    if (channel.disposed || !channel.registrations.has(registration)) {
      return () => {};
    }

    log.debug(`[EventCoordinator] Registered event "${eventName}" for window "${windowId}"`);

    return () => {
      this.unregister(eventName, channel, registration);
    };
  }

  /**
   * Unregister a single handler registration; disposes the Tauri listener when empty.
   */
  private unregister(eventName: string, channel: EventChannel, registration: EventRegistration) {
    if (!channel.registrations.delete(registration)) return;

    log.debug(
      `[EventCoordinator] Unregistered event "${eventName}" for window "${registration.windowId}"`,
    );

    if (channel.registrations.size === 0) {
      channel.disposed = true;
      channel.unlisten?.();
      channel.unlisten = undefined;
      if (this.channels.get(eventName) === channel) {
        this.channels.delete(eventName);
      }
    }
  }

  /**
   * Determine if a window should handle a specific event
   * This is where routing rules are defined
   */
  private shouldWindowHandleEvent(windowId: WindowId, eventName: string): boolean {
    // Event routing rules
    const routingRules: Record<string, WindowId | "all"> = {
      // Transcription events
      "transcription-complete": "pill", // Pill window handles paste/clipboard/save
      "main-navigate": "main",
      "island-navigate": "main",
      "history-updated": "main", // Main window reloads history
      "audio-level": "all", // pill wave + Recording screen mic meter
      "recording-state-changed": "all",

      // Model events should go to all windows (for onboarding support)
      "download-progress": "all",
      "model-downloaded": "all",
      "model-verifying": "all",
      "download-cancelled": "all",
      "download-error": "all",

      // Recording/transcription errors now use island problem events directly,
      // not as routed events. Only domain-specific main window errors are listed here.
      "parakeet-unavailable": "main",

      // Debug events
      "test-event": "pill",
    };

    const rule = routingRules[eventName];

    // If no rule defined, only active window handles it
    if (!rule) {
      return windowId === this.activeWindow;
    }

    // If rule is "all", all windows handle it
    if (rule === "all") {
      return true;
    }

    // Otherwise, check if this window matches the rule
    return windowId === rule;
  }

  /**
   * Clear all registrations for a window (useful on unmount)
   */
  clearWindowRegistrations(windowId: WindowId) {
    for (const [eventName, channel] of this.channels.entries()) {
      for (const reg of channel.registrations) {
        if (reg.windowId === windowId) {
          channel.registrations.delete(reg);
        }
      }

      if (channel.registrations.size === 0) {
        channel.disposed = true;
        channel.unlisten?.();
        channel.unlisten = undefined;
        this.channels.delete(eventName);
      }
    }

    log.debug(`[EventCoordinator] Cleared all registrations for window "${windowId}"`);
  }

  /**
   * Get debug information about current registrations
   */
  getDebugInfo() {
    const info: Record<string, string[]> = {};
    for (const [eventName, channel] of this.channels.entries()) {
      info[eventName] = [...channel.registrations].map((reg) => reg.windowId);
    }
    return {
      activeWindow: this.activeWindow,
      registrations: info,
    };
  }
}

// Export singleton instance
export const eventCoordinator = EventCoordinator.getInstance();
