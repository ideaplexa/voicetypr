"use client";
import { Button } from "@/components/ui/button";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { cn } from "@/lib/utils";
import { defaultFilter } from "cmdk";
import { Check, ChevronsUpDown, Mic } from "lucide-react";
import * as React from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { toast } from "sonner";
import { createLogger } from "@/lib/logger";

const log = createLogger("microphone");

interface MicrophoneSelectionProps {
  value?: string;
  onValueChange: (value: string | undefined) => void;
  className?: string;
  choices?: { devices: string[]; defaultLabel?: string };
  disabled?: boolean;
}

export function MicrophoneSelection({ value, onValueChange, className, choices, disabled }: MicrophoneSelectionProps) {
  const [open, setOpen] = React.useState(false);
  const [watchedDevices, setDevices] = React.useState<string[]>([]);
  const [systemDefault, setSystemDefault] = React.useState<string>();
  const [loading, setLoading] = React.useState(false);
  const watchDevices = choices === undefined;

  // A chosen microphone that disconnects stays chosen: recordings use the system
  // default while it is away and switch back when it returns.
  React.useEffect(() => {
    if (!watchDevices) return;
    let cancelled = false;
    let latest = 0;
    let eventSeen = false;
    const readSystemDefault = (request: number) =>
      invoke<string>("get_current_audio_device")
        .then((name) => name, () => undefined)
        .then((name) => {
          if (!cancelled && request === latest) setSystemDefault(name);
        });
    const applyDeviceList = (audioDevices: string[]) => {
      setDevices(audioDevices);
      void readSystemDefault(++latest);
    };

    const listenerPromise = listen<string[]>("audio-devices-updated", ({ payload }) => {
      if (cancelled) return;
      eventSeen = true;
      log.debug("Audio devices updated:", Array.isArray(payload) ? payload.length : 0);
      applyDeviceList(Array.isArray(payload) ? payload : []);
    }).catch((error) => {
      log.warn("Failed to listen for audio device updates:", error);
      return () => {};
    });

    const initializeDevices = async () => {
      try {
        setLoading(true);
        await listenerPromise;
        const audioDevices = await invoke<string[]>("get_audio_devices");
        if (cancelled || eventSeen) return;
        log.debug("Fetched audio devices:", audioDevices.length);
        applyDeviceList(audioDevices);
      } catch (error) {
        if (cancelled) return;
        log.error("Failed to initialize audio devices:", error);
        toast.error("Failed to load audio devices");
      } finally {
        if (!cancelled) setLoading(false);
      }
    };

    void initializeDevices();

    return () => {
      cancelled = true;
      listenerPromise
        .then((dispose) => {
          dispose();
        })
        .catch((error) => {
          log.warn("Failed to unsubscribe from audio device updates:", error);
        });
    };
  }, [watchDevices]);

  const handleDeviceSelect = (deviceName: string | undefined) => {
    onValueChange(deviceName);
    setOpen(false);
  };

  const devices = choices?.devices ?? watchedDevices;
  const defaultLabel = choices?.defaultLabel ?? (systemDefault ? `Default (${systemDefault})` : "Default");
  const displayValue = !value
    ? defaultLabel
    : choices || devices.includes(value)
      ? value
      : `${value} (not connected, using ${systemDefault ?? "default"})`;

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <Button
            variant="outline"
            role="combobox"
            aria-expanded={open}
            className={cn("w-64 justify-between", className)}
            disabled={loading || disabled}
          />
        }
      >
        <div className="flex min-w-0 items-center gap-2">
          <Mic className="h-4 w-4" />
          <span className="truncate">{displayValue}</span>
        </div>
        <ChevronsUpDown className="opacity-50" />
      </PopoverTrigger>
      <PopoverContent className="w-64 p-0">
        <Command filter={(value, search) => defaultFilter(value.replace(/^:/, "").trim(), search)}>
          <CommandInput placeholder="Search microphone..." className="h-9" />
          <CommandList>
            <CommandEmpty>No microphone found.</CommandEmpty>
            <CommandGroup>
              {/* Default option */}
              <CommandItem
                key="default"
                value="default"
                onSelect={() => handleDeviceSelect(undefined)}
              >
                <Mic className="mr-2 h-4 w-4" />
                <span className="truncate">{defaultLabel}</span>
                <Check className={cn("ml-auto", !value ? "opacity-100" : "opacity-0")} />
              </CommandItem>
              {/* Available devices */}
              {devices.map((device) => (
                <CommandItem
                  key={`:${device}`}
                  value={`:${device}`}
                  onSelect={() => handleDeviceSelect(device)}
                >
                  <Mic className="mr-2 h-4 w-4" />
                  <span className="truncate">{device}</span>
                  <Check
                    className={cn("ml-auto", value === device ? "opacity-100" : "opacity-0")}
                  />
                </CommandItem>
              ))}
            </CommandGroup>
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}
