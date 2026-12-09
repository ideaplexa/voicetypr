import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";

const fail = () => { throw new Error("invalid"); };
const rows = path => readFileSync(path, "utf8").trimEnd().split("\n").map(l => JSON.parse(l));
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const save = (path, content) => writeFileSync(path, content, { flag: "wx", mode: 0o600 });

async function compare([scorer, refs, f32, q8, deltas, summary]) {
  if (process.argv.length !== 8 || process.platform === "win32") fail();
  const code = readFileSync(scorer);
  const blob = createHash("sha1").update(`blob ${code.length}\0`).update(code).digest("hex");
  if (blob !== "d0a458a99f5dcd55bfcc8f7f04dc9a44ebac572f") fail();
  const {scoreClip, rateWithInterval, pairedComparison, detectLanguage} = await import(`data:text/javascript;base64,${code.toString("base64")}`);
  const sets = [refs, f32, q8].map(path => {
    const input = rows(path);
    if (input.length !== 100) fail();
    return new Map(input.map(r => [r.runtime_id,r]));
  });
  if (sets.some(s => s.size !== 100)) fail();
  const records = [];
  let spanishRegression = false;
  const decision = step => step ? [step.frame, step.token, step.duration] : null;
  for (const [id, ref] of sets[0]) {
    const [a,b] = sets.slice(1).map(s => s.get(id));
    if (!a || !b || a.precision !== "f32" || b.precision !== "rowq8" ||
        a.semantics !== b.semantics ||
        a.model_sha256 !== "3cace5a1c52bbe7316f0ebdc5bdd91261d6f42970a55dc618198d8ea2866269d" ||
        b.model_sha256 !== "c909799d578c3840bf2ec160bde26641a658d912e80ece2f85d6bb25b8b7dd93" ||
        ![a,b].every(r => r.frontend === "ggml-pinned" && r.threads === 1 &&
          r.clip_id === ref.clip_id && r.language === ref.language && r.pcm_sha256 === ref.audio_sha256 &&
          same(r.steps.filter(s => s.token !== 8192).map(s => s.token), r.tokens))) fail();
    const score = hypothesis => scoreClip({reference: ref.reference, hypothesis, lang: ref.language});
    const [sc0, sca, scb] = [ref.ggml_hypothesis, a.text, b.text].map(score);
    if (ref.clip_id === "fleurs/es_419/9263390265082400411.wav") {
      if (ref.language !== "es" ||
          ref.audio_sha256 !== "466047fc1b854ea41c61de02607900b0c1db6d0583e7658814676cb84ca0de0d" ||
          ![a,b].every(r => detectLanguage(r.text).lang === "es") ||
          ![sca,scb].every(s => s.ref_words === 51 && s.word_errors === 0 && s.wrong_language === null)) fail();
      spanishRegression = true;
    }
    if (sc0.ref_words !== ref.ref_words || sc0.word_errors !== ref.ggml_word_errors) fail();
    const firstMismatch = (left, right, pick) => {
      const n = Math.max(left.length, right.length);
      for (let i = 0; i < n; i++) {
        if (!same(pick(left[i]), pick(right[i]))) return {index:i, f32:left[i] ?? null, rowq8:right[i] ?? null};
      }
      return null;
    };
    const emitted = r => r.steps.filter(s => s.token !== 8192);
    records.push({
      runtime_id:id, clip_id:ref.clip_id, language:ref.language,
      ref_words:sc0.ref_words, stage0_errors:sc0.word_errors, f32_errors:sca.word_errors, rowq8_errors:scb.word_errors,
      same_tokens:same(a.tokens,b.tokens), same_text:a.text===b.text,
      same_f32_stage0:a.text===ref.ggml_hypothesis, same_rowq8_stage0:b.text===ref.ggml_hypothesis,
      first_token_difference:firstMismatch(emitted(a),emitted(b),s=>s?.token ?? null),
      first_walk_difference:firstMismatch(a.steps,b.steps,decision),
    });
  }
  const sum = (r,k) => r.reduce((s,x)=>s+Number(x[k]),0);
  const stats = r => ({
    clips:r.length, ref_words:sum(r,"ref_words"),
    ...Object.fromEntries(["stage0","f32","rowq8"].map(k => [
      k,{errors:sum(r,`${k}_errors`),wer:rateWithInterval(r,`${k}_errors`,"ref_words")}
    ])),
    paired_rowq8_minus_f32:pairedComparison(r.map(x=>({
      a:{ errors:x.f32_errors, words:x.ref_words }, b:{ errors:x.rowq8_errors, words:x.ref_words }
    })),"errors","words"),
    same_tokens:sum(r,"same_tokens"), same_text:sum(r,"same_text"),
    same_f32_stage0:sum(r,"same_f32_stage0"), same_rowq8_stage0:sum(r,"same_rowq8_stage0"),
    same_walk:r.filter(x=>!x.first_walk_difference).length,
  });
  const overall = stats(records);
  if (!spanishRegression || overall.ref_words !== 2273 || overall.stage0.errors !== 130) fail();
  const by_language = Object.fromEntries([...new Set(records.map(x=>x.language))]
    .map(lang=>[lang,stats(records.filter(x=>x.language===lang))]));
  save(deltas,records.map(r=>JSON.stringify(r)+"\n").join(""));
  save(summary,JSON.stringify({scorer_blob:blob,spanish_language_regression:spanishRegression,overall,by_language},null,2)+"\n");
  process.stdout.write(`${overall.clips} ${overall.ref_words} ${overall.stage0.errors} ${overall.f32.errors} ${overall.rowq8.errors} ${overall.same_tokens}\n`);
}

compare(process.argv.slice(2)).catch(()=>{ process.stderr.write("1\n"); process.exitCode=1; });
