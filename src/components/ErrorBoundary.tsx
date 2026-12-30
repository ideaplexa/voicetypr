import { AlertCircle, RefreshCw, Bug } from "lucide-react";
import React, { lazy, Suspense, useState } from "react";
import { ErrorBoundary as ReactErrorBoundary, type FallbackProps } from "react-error-boundary";
import { Button } from "./ui/button";
import { createLogger } from "@/lib/logger";

const CrashReportDialog = lazy(() =>
  import("./CrashReportDialog").then((m) => ({ default: m.CrashReportDialog })),
);

const log = createLogger("error-boundary");

type ErrorFallbackProps = FallbackProps;

const asError = (error: unknown): Error => {
  if (error instanceof Error) {
    return error;
  }
  if (typeof error === "string" && error.length > 0) {
    return new Error(error);
  }
  return new Error("Unknown error");
};

function ErrorFallback({ error, resetErrorBoundary }: ErrorFallbackProps) {
  const [showReportDialog, setShowReportDialog] = useState(false);

  return (
    <>
      <div className="flex flex-col items-center justify-center min-h-[200px] p-8 space-y-4">
        <AlertCircle className="w-12 h-12 text-destructive" />
        <div className="text-center space-y-2">
          <h2 className="text-lg font-semibold">Something went wrong</h2>
          <p className="text-sm text-muted-foreground max-w-md">
            {asError(error).message || "An unexpected error occurred"}
          </p>
        </div>
        <div className="flex gap-2">
          <Button onClick={resetErrorBoundary} variant="outline" size="sm" className="gap-2">
            <RefreshCw className="w-4 h-4" />
            Try again
          </Button>
          <Button
            onClick={() => setShowReportDialog(true)}
            variant="destructive"
            size="sm"
            className="gap-2"
          >
            <Bug className="w-4 h-4" />
            Report Bug
          </Button>
        </div>
      </div>

      {showReportDialog && (
        <Suspense fallback={null}>
          <CrashReportDialog
            error={asError(error)}
            isOpen={showReportDialog}
            onClose={() => setShowReportDialog(false)}
            onRetry={resetErrorBoundary}
          />
        </Suspense>
      )}
    </>
  );
}

interface AppErrorBoundaryProps {
  children: React.ReactNode;
  fallback?: React.ComponentType<FallbackProps>;
  onError?: (error: Error, errorInfo: React.ErrorInfo) => void;
  onReset?: () => void;
  showCrashReporter?: boolean;
}

export function AppErrorBoundary({
  children,
  fallback,
  onError,
  onReset,
  showCrashReporter = true,
}: AppErrorBoundaryProps) {
  const FallbackComponent = fallback || (showCrashReporter ? ErrorFallback : SimpleFallback);

  return (
    <ReactErrorBoundary
      FallbackComponent={FallbackComponent}
      onError={(error, errorInfo) => {
        const normalizedError = asError(error);
        log.error("Error caught by boundary:", normalizedError, errorInfo);
        if (onError) {
          onError(normalizedError, errorInfo);
        }
      }}
      onReset={onReset}
    >
      {children}
    </ReactErrorBoundary>
  );
}

// Simple fallback without crash reporter (for nested boundaries)
function SimpleFallback({ error, resetErrorBoundary }: ErrorFallbackProps) {
  return (
    <div className="flex flex-col items-center justify-center min-h-[200px] p-8 space-y-4">
      <AlertCircle className="w-12 h-12 text-destructive" />
      <div className="text-center space-y-2">
        <h2 className="text-lg font-semibold">Something went wrong</h2>
        <p className="text-sm text-muted-foreground max-w-md">
          {asError(error).message || "An unexpected error occurred"}
        </p>
      </div>
      <Button onClick={resetErrorBoundary} variant="outline" size="sm" className="gap-2">
        <RefreshCw className="w-4 h-4" />
        Try again
      </Button>
    </div>
  );
}
