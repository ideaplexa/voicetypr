import { invoke } from "@tauri-apps/api/core";
import { useState, useEffect } from "react";
import { isMacOS } from "@/lib/platform";
import { AppBrandIcon } from "@/components/icons/BrandMarks";

const appIconRequests = new Map<string, Promise<string | null>>();

function loadApplicationIcon(processPath: string): Promise<string | null> {
  const cached = appIconRequests.get(processPath);
  if (cached) return cached;

  const request = invoke<string | null>("get_application_icon", { processPath }).catch(() => null);
  appIconRequests.set(processPath, request);
  return request;
}

export function RecentRecordingApplicationIcon({
  appName,
  processPath,
  size = 4,
}: {
  appName: string;
  processPath?: string;
  size?: 4 | 7 | 8;
}) {
  const [icon, setIcon] = useState<string | null>(null);

  useEffect(() => {
    if (!isMacOS || !processPath) return;

    let cancelled = false;
    void loadApplicationIcon(processPath).then((loadedIcon) => {
      if (!cancelled) setIcon(loadedIcon);
    });
    return () => {
      cancelled = true;
    };
  }, [processPath]);

  return (
    <span
      aria-label={`Application: ${appName}`}
      className={`grid shrink-0 place-items-center ${size === 8 ? "size-8" : size === 7 ? "size-7" : "size-4"}`}
    >
      {icon ? (
        <img src={icon} alt="" className={`${size === 8 ? "size-8 rounded-[8px]" : size === 7 ? "size-7 rounded-[7px]" : "size-4 rounded-[4px]"}`} />
      ) : (
        <AppBrandIcon appName={appName} size={size} />
      )}
    </span>
  );
}
