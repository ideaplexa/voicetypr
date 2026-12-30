import { useEffect, useRef, useCallback } from "react";
import { eventCoordinator } from "@/lib/EventCoordinator";
import type { UnlistenFn } from "@tauri-apps/api/event";

type WindowId = "main" | "pill" | "onboarding";

/**
 * Hook to easily register event handlers through the EventCoordinator
 * Automatically handles cleanup on unmount (including in-flight async registrations).
 */
export function useEventCoordinator(windowId: WindowId) {
  const unlistenersRef = useRef<UnlistenFn[]>([]);
  const unmountedRef = useRef(false);
  const mountEpochRef = useRef(0);

  useEffect(() => {
    unmountedRef.current = false;
    mountEpochRef.current += 1;
    // Set this window as active when component mounts
    eventCoordinator.setActiveWindow(windowId);

    // Cleanup function
    return () => {
      unmountedRef.current = true;
      mountEpochRef.current += 1;
      // Unregister all event listeners for this component
      unlistenersRef.current.forEach((unlisten) => unlisten());
      unlistenersRef.current = [];
    };
  }, [windowId]);

  /**
   * Register an event handler
   * @param eventName The name of the event to listen for
   * @param handler The handler function to call when event is received
   */
  const registerEvent = useCallback(
    async <T = unknown>(eventName: string, handler: (payload: T) => void | Promise<void>) => {
      if (unmountedRef.current) {
        return () => {};
      }
      const epoch = mountEpochRef.current;
      const unlisten = await eventCoordinator.register(windowId, eventName, handler);
      if (unmountedRef.current || mountEpochRef.current !== epoch) {
        unlisten();
        return () => {};
      }
      unlistenersRef.current.push(unlisten);
      return () => {
        const index = unlistenersRef.current.indexOf(unlisten);
        if (index !== -1) {
          unlistenersRef.current.splice(index, 1);
        }
        unlisten();
      };
    },
    [windowId],
  );

  const setActive = useCallback(() => {
    eventCoordinator.setActiveWindow(windowId);
  }, [windowId]);

  const getDebugInfo = useCallback(() => {
    return eventCoordinator.getDebugInfo();
  }, []);

  return {
    registerEvent,
    setActive,
    getDebugInfo,
  };
}
