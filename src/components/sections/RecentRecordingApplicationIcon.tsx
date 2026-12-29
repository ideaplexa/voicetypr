import { invoke } from "@tauri-apps/api/core";
import { useState, useEffect } from "react";
import { isMacOS, isWindows } from "@/lib/platform";
import { AppBrandIcon } from "@/components/icons/BrandMarks";

const appIconRequests = new Map<string, Promise<string | null>>();
const cachedIconRequests = new Map<string, Promise<string | null>>();
const PNG_DATA_URL = /^data:image\/png;base64,[A-Za-z0-9+/]+={0,2}$/;

function pngOrNull(icon: string | null): string | null {
  return icon && PNG_DATA_URL.test(icon) ? icon : null;
}

function loadApplicationIcon(processPath: string): Promise<string | null> {
  const cached = appIconRequests.get(processPath);
  if (cached) return cached;

  const request = invoke<string | null>("get_application_icon", { processPath })
    .then(pngOrNull)
    .catch(() => null);
  appIconRequests.set(processPath, request);
  return request;
}

/** The icon Insights shows. A miss is forgotten so a later row can ask again. */
function loadCachedIcon(iconKey: string): Promise<string | null> {
  const cached = cachedIconRequests.get(iconKey);
  if (cached) return cached;

  const request = invoke<string | null>("pill_app_icon", { iconKey })
    .then(pngOrNull)
    .catch(() => null)
    .then((icon) => {
      if (!icon) cachedIconRequests.delete(iconKey);
      return icon;
    });
  cachedIconRequests.set(iconKey, request);
  return request;
}

export function RecentRecordingApplicationIcon({
  appName,
  processPath,
  fallbackProcessPath,
  iconKey,
  size = 4,
}: {
  appName: string;
  processPath?: string;
  /** The app's newest path, tried when this row's own has no icon. */
  fallbackProcessPath?: string;
  /** The app's key in the backend icon cache, tried when no path has an icon. */
  iconKey?: string;
  size?: 4 | 7 | 8;
}) {
  const [loaded, setLoaded] = useState<{ key: string; icon: string | null } | null>(null);
  const supportsApplicationIcon = isMacOS || isWindows;
  const path = processPath || fallbackProcessPath;
  const fallback = fallbackProcessPath !== path ? fallbackProcessPath : undefined;
  const key = JSON.stringify([path, fallback, iconKey]);

  useEffect(() => {
    if (!supportsApplicationIcon || (!path && !iconKey)) return;

    let cancelled = false;
    void (path ? loadApplicationIcon(path) : Promise.resolve(null))
      .then((own) => own ?? (fallback ? loadApplicationIcon(fallback) : null))
      .then((found) => found ?? (iconKey ? loadCachedIcon(iconKey) : null))
      .then((icon) => {
        if (!cancelled) setLoaded({ key, icon });
      });
    return () => {
      cancelled = true;
    };
  }, [path, fallback, iconKey, key, supportsApplicationIcon]);

  const icon = supportsApplicationIcon && loaded && loaded.key === key ? loaded.icon : null;

  return (
    <span
      aria-label={`Application: ${appName}`}
      className={`grid shrink-0 place-items-center ${size === 8 ? "size-8" : size === 7 ? "size-7" : "size-4"}`}
    >
      {icon ? (
        <img src={icon} alt="" onError={() => setLoaded({ key, icon: null })} className={`${size === 8 ? "size-8 rounded-[8px]" : size === 7 ? "size-7 rounded-[7px]" : "size-4 rounded-[4px]"}`} />
      ) : (
        <AppBrandIcon appName={appName} size={size} />
      )}
    </span>
  );
}
