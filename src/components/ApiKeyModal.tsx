import { ExternalLink, Loader2 } from "lucide-react";
import React, { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { getErrorMessage } from "@/utils/error";

interface ApiKeyModalProps {
  isOpen: boolean;
  inline?: boolean;
  onClose: () => void;
  /** A rejection is shown under the field, with what was typed left in place. */
  onSubmit: (apiKey: string) => void | Promise<void>;
  providerName: string;
  isLoading?: boolean;
  title?: string;
  description?: string;
  submitLabel?: string;
  docsUrl?: string;
}

export function ApiKeyModal({
  isOpen,
  inline = false,
  onClose,
  onSubmit,
  providerName,
  isLoading = false,
  title,
  description,
  submitLabel = "Save API Key",
  docsUrl,
}: ApiKeyModalProps) {
  const [apiKey, setApiKey] = useState("");
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!apiKey.trim() || isLoading) return;
    setError(null);
    try {
      await onSubmit(apiKey);
    } catch (reason) {
      setError(getErrorMessage(reason, "Couldn't save this key."));
    }
  };

  // The field is disabled while saving, which drops its focus.
  useEffect(() => {
    if (error && !isLoading) inputRef.current?.focus();
  }, [error, isLoading]);

  const handleClose = () => {
    // Closing mid-save would lose the typed key and hide whether it was saved.
    if (isLoading) return;
    setApiKey("");
    setError(null);
    onClose();
  };

  // Clear input whenever the modal closes — adjusted during render so Esc and
  // overlay-click closes (which bypass handleClose) reset too.
  const [wasOpen, setWasOpen] = useState(isOpen);
  if (wasOpen !== isOpen) {
    setWasOpen(isOpen);
    if (!isOpen) {
      setApiKey("");
      setError(null);
    }
  }

  const getProviderDisplayName = () => {
    switch (providerName.toLowerCase()) {
      case "gemini":
        return "Gemini";
      case "openai":
        return "OpenAI";
      case "anthropic":
        return "Anthropic";
      case "soniox":
        return "Soniox";
      case "meta muse":
      case "muse":
        return "Meta Muse";
      case "assemblyai":
        return "AssemblyAI";
      default:
        return providerName;
    }
  };

  const getProviderUrl = () => {
    switch (providerName.toLowerCase()) {
      case "gemini":
        return "https://aistudio.google.com/apikey";
      case "openai":
        return "https://platform.openai.com/api-keys";
      case "anthropic":
        return "https://console.anthropic.com/settings/keys";
      case "soniox":
        return "https://soniox.com/docs/stt/get-started";
      case "meta muse":
      case "muse":
        return "https://dev.meta.ai/docs/api-reference/voice/realtime";
      case "assemblyai":
        return "https://app.assemblyai.com";
      default:
        return "";
    }
  };

  const displayName = getProviderDisplayName();
  const providerUrl = docsUrl ?? getProviderUrl();
  const resolvedTitle = title ?? `Add ${displayName} API Key`;
  const resolvedDescription =
    description ??
    `Enter your API key to enable ${displayName}. Your key is stored securely in the system keychain.`;

  const form = (
    <form onSubmit={handleSubmit}>
      <div className="space-y-2">
        {inline ? (
          <h3 className="text-sm font-semibold">{resolvedTitle}</h3>
        ) : (
          <DialogTitle>{resolvedTitle}</DialogTitle>
        )}
        {inline ? (
          <p className="text-sm text-muted-foreground">{resolvedDescription}</p>
        ) : (
          <DialogDescription>{resolvedDescription}</DialogDescription>
        )}
      </div>

      <div className="grid gap-4 py-4">
        <div className="grid gap-2">
          <Label htmlFor="apiKey">API Key</Label>
          <Input
            ref={inputRef}
            id="apiKey"
            type="password"
            placeholder={`Enter your ${displayName} API key`}
            value={apiKey}
            onChange={(e) => {
              setApiKey(e.target.value);
              setError(null);
            }}
            disabled={isLoading}
            aria-invalid={error ? true : undefined}
            aria-describedby={error ? "apiKey-error" : undefined}
            autoFocus
          />
          {error ? (
            <p id="apiKey-error" role="alert" className="text-xs text-destructive">
              {error}
            </p>
          ) : null}
        </div>

        {providerUrl && (
          <div className="text-sm text-muted-foreground">
            <a
              href={providerUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1 hover:underline"
            >
              Get your {displayName} API key
              <ExternalLink className="h-3 w-3" />
            </a>
          </div>
        )}
      </div>

      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" onClick={handleClose} disabled={isLoading}>
          Cancel
        </Button>
        <Button type="submit" disabled={!apiKey.trim() || isLoading}>
          {isLoading ? (
            <>
              <Loader2 className="h-4 w-4 animate-spin" />
              Saving...
            </>
          ) : (
            submitLabel
          )}
        </Button>
      </div>
    </form>
  );
  if (inline)
    return isOpen ? (
      <section className="rounded-[14px] border border-border bg-card p-[18px]">{form}</section>
    ) : null;
  return (
    <Dialog open={isOpen} onOpenChange={handleClose}>
      <DialogContent className="sm:max-w-[425px]">{form}</DialogContent>
    </Dialog>
  );
}
