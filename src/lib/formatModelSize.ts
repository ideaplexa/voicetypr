export function formatModelSize(bytes: number): string {
  const mb = Math.round(bytes / 1_000_000);
  if (mb < 1000) return `${mb} MB`;
  return `${(Math.round(bytes / 100_000_000) / 10).toFixed(1)} GB`;
}
