export function validateRun(manifest, rows) {
  const artifact = "833bffc9513b2cae867ee9e51633cfd11e4d51aaa5597c8ac02159385a2b426f";
  if (manifest.length !== 100 || new Set(manifest.map((r) => r.id)).size !== 100) throw new Error("MANIFEST");
  const byId = new Map(manifest.map((r) => [r.id, r]));
  if (rows.length !== 100 || new Set(rows.map((r) => r.id)).size !== 100) throw new Error("COUNT");
  if (new Set(rows.map((r) => r.backend)).size !== 1 || new Set(rows.map((r) => r.decoder)).size !== 1) throw new Error("MIXED_RUN");
  for (const row of rows) {
      const clip = byId.get(row.id);
      if (!clip || row.file !== clip.file || row.lang !== clip.lang || row.status !== "OK"
          || row.model !== "parakeet-tdt-0.6b-v3-f16" || row.model_sha256 !== artifact
          || !/^[a-f0-9]{64}$/.test(row.audio_sha256)
          || (clip.audio_sha256 && row.audio_sha256 !== clip.audio_sha256)
          || !Array.isArray(row.tokens)) throw new Error("IDENTITY");
  }
}

export function validateRunPair(manifest, rows, comparison, mode) {
  if (!["decoder", "backend"].includes(mode)) throw new Error("PAIR_MODE");
  validateRun(manifest, rows);
  validateRun(manifest, comparison);
  const byId = new Map(comparison.map((r) => [r.id, r]));
  for (const row of rows) {
    if (row.audio_sha256 !== byId.get(row.id).audio_sha256) throw new Error("AUDIO_IDENTITY");
  }
  const a = rows[0], b = comparison[0];
  if (mode === "decoder") {
    if (a.backend !== b.backend || new Set([a.decoder, b.decoder]).size !== 2
        || ![a.decoder, b.decoder].every((v) => ["rust", "native"].includes(v))) throw new Error("DECODERS");
  } else if (a.decoder !== "rust" || b.decoder !== "rust"
      || new Set([a.backend, b.backend]).size !== 2
      || ![a.backend, b.backend].every((v) => ["cpu", "metal"].includes(v))) {
    throw new Error("BACKENDS");
  }
}
