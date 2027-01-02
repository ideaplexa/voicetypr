import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (file) => readFileSync(new URL(file, import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const native = read('../workflows/native-ci.yml');
const ci = read('../workflows/ci.yml');
const release = read('../workflows/release.yml');

function job(name, workflow = native) {
  const block = workflow.split(/(?=^  [\w-]+:)/m).find((part) => part.startsWith(`  ${name}:\n`));
  assert.ok(block, `Missing job ${name}`);
  return block;
}

const RELEASE_LANES = [
  ['run_macos_checks', 'macos-checks'],
  ['run_macos_bundle', 'macos-bundle'],
  ['run_windows_checks', 'windows-checks'],
  ['run_windows_bundle', 'windows-bundle'],
  ['run_windows_haswell_sde', 'windows-haswell-sde'],
];

test('reusable native workflow exposes boolean lane inputs with safe defaults', () => {
  const inputs = native.split('permissions:')[0];
  for (const [input] of RELEASE_LANES) {
    assert.match(
      inputs,
      new RegExp(`      ${input}:\\n        type: boolean\\n        required: false\\n        default: true\\n`),
      input,
    );
  }
  assert.match(
    inputs,
    /      run_rust_speech_cpu_only:\n        type: boolean\n        required: false\n        default: false\n/,
  );
});

const MACOS_ARM64_RUNNER =
  "${{ github.event_name == 'workflow_dispatch' && github.repository == 'ideaplexa/voicetypr' && github.event.inputs.use_depot_macos == 'true' && 'depot-macos-26' || 'macos-15' }}";
const MACOS_CHECKS_CACHE_KEY =
  "${{ github.event_name == 'workflow_dispatch' && github.repository == 'ideaplexa/voicetypr' && github.event.inputs.use_depot_macos == 'true' && 'depot-macos-arm64-checks' || 'macos-arm64-checks' }}";
const MACOS_ISOLATED_CACHE_KEY =
  "${{ github.event_name == 'workflow_dispatch' && github.repository == 'ideaplexa/voicetypr' && github.event.inputs.use_depot_macos == 'true' && 'depot-macos-26' || 'macos-15' }}";

test('release gates depend on enabled lanes and propagate only their success', () => {
  for (const [platform, runner, lanes] of [
    [
      'macos',
      MACOS_ARM64_RUNNER,
      [
        ['macos-checks', 'run_macos_checks'],
        ['macos-rc', 'run_macos_checks'],
        ['macos-bundle', 'run_macos_bundle'],
      ],
    ],
    [
      'windows',
      'windows-2022',
      [
        ['windows-checks', 'run_windows_checks'],
        ['windows-rc', 'run_windows_checks'],
        ['windows-bundle', 'run_windows_bundle'],
        ['windows-haswell-sde', 'run_windows_haswell_sde'],
      ],
    ],
  ]) {
    const gate = job(`build-${platform}`);
    assert.ok(read('./release-ci-gate.mjs').includes(`'native / build-${platform}'`));
    assert.ok(gate.includes(`needs: [${lanes.map(([lane]) => lane).join(', ')}]`));
    assert.match(gate, /runs-on: ubuntu-latest/);
    assert.doesNotMatch(gate, /^    name:|continue-on-error:/m);

    const enabledExpression = [...new Set(lanes.map(([, input]) => `inputs.${input}`))].join(' || ');
    assert.ok(gate.includes(`(${enabledExpression})`), `${platform} enabled-lane expression`);
    const requirements = platform === 'macos'
      ? [
        "(!inputs.run_macos_checks || (needs.macos-checks.result == 'success' && needs.macos-rc.result == 'success'))",
        "(!inputs.run_macos_bundle || needs.macos-bundle.result == 'success')",
      ]
      : [
        "(!inputs.run_windows_checks || (needs.windows-checks.result == 'success' && needs.windows-rc.result == 'success'))",
        "(!inputs.run_windows_bundle || needs.windows-bundle.result == 'success')",
        "(!inputs.run_windows_haswell_sde || needs.windows-haswell-sde.result == 'success')",
      ];
    for (const requirement of requirements) {
      assert.ok(gate.includes(requirement), `${platform} gate requirement: ${requirement}`);
    }
    for (const [lane, input] of lanes) {
      const child = job(lane);
      assert.ok(child.includes(`if: \${{ inputs.${input} }}`));
      assert.ok(child.includes(`runs-on: ${runner}`));
      assert.doesNotMatch(child, /^    (needs|name):|continue-on-error:/m);
    }
  }

  assert.ok(
    job('build-macos').includes(
      'if: >-\n' +
        '      ${{ !cancelled() &&\n' +
        '      (inputs.run_macos_checks || inputs.run_macos_bundle) &&\n' +
        "      (!inputs.run_macos_checks || (needs.macos-checks.result == 'success' && needs.macos-rc.result == 'success')) &&\n" +
        "      (!inputs.run_macos_bundle || needs.macos-bundle.result == 'success') }}",
    ),
  );
  assert.ok(
    job('build-windows').includes(
      'if: >-\n' +
        '      ${{ !cancelled() &&\n' +
        '      (inputs.run_windows_checks || inputs.run_windows_bundle || inputs.run_windows_haswell_sde) &&\n' +
        "      (!inputs.run_windows_checks || (needs.windows-checks.result == 'success' && needs.windows-rc.result == 'success')) &&\n" +
        "      (!inputs.run_windows_bundle || needs.windows-bundle.result == 'success') &&\n" +
        "      (!inputs.run_windows_haswell_sde || needs.windows-haswell-sde.result == 'success') }}",
    ),
  );

  assert.match(job('return-probe-rows'), /needs: build-windows[\s\S]*name: ci-windows-x64-preview/);
  assert.ok(job('return-probe-rows').includes('runs-on: windows-2022'));
  assert.match(job('windows-bundle'), /name: ci-windows-x64-preview[\s\S]*name: ci-windows-x64-nsis/);
  assert.match(job('macos-bundle'), /name: ci-macos-aarch64-preview/);
});

test('macos-rc runs only the long RC rows in parallel with the full macOS setup', () => {
  const checks = job('macos-checks');
  const rc = job('macos-rc');
  for (const absent of ['Cache the RC check model and clips', 'RC check rows, headless', 'RC fault rows, headless']) {
    assert.ok(!checks.includes(absent), `macos-checks still owns ${absent}`);
  }
  for (const present of ['Rust tests', 'Whisper eager CPU fixture parity', 'Clippy']) {
    assert.ok(checks.includes(`name: ${present}`), `macos-checks keeps ${present}`);
  }
  assert.ok(checks.includes('cargo test --workspace --locked --no-run --message-format=json-render-diagnostics'));
  assert.ok(checks.includes('workspace-tests-compile.jsonl'));
  assert.ok(checks.includes('workspace-tests.jsonl'));
  assert.ok(checks.includes('### macOS Rust test timing'));
  assert.ok(checks.indexOf('--no-run') < checks.indexOf('workspace-tests.jsonl'));

  assert.ok(rc.includes('timeout-minutes: 90'));
  for (const setup of [
    '- *checkout',
    '- *swift-toolchain',
    '- *swift-version',
    '- *swift-cache',
    '- *node',
    '- *pnpm',
    '- *rust',
    '- *install',
  ]) {
    assert.ok(rc.includes(setup), `macos-rc misses ${setup}`);
  }
  assert.ok(rc.includes('uses: Swatinem/rust-cache@'));
  assert.ok(rc.includes('prefix-key: v0-rust-whisper-eager-v1'));
  assert.ok(rc.includes(`shared-key: ${MACOS_CHECKS_CACHE_KEY}`));
  assert.ok(rc.includes('save-if: false'));
  assert.ok(checks.includes(`shared-key: ${MACOS_CHECKS_CACHE_KEY}`));
  assert.ok(job('macos-bundle').includes(`key: ${MACOS_ISOLATED_CACHE_KEY}`));
  assert.ok(rc.includes('env-vars: GGML CMAKE'));
  assert.ok(rc.includes('key: rc-check-base-en-a03779c8-${{ hashFiles(\'scripts/rc-check/clips.json\') }}'));
  assert.ok(rc.includes('run: bash scripts/rc-check/ci.sh\n'));
  assert.ok(rc.includes('RC_CHECK_SKIP_BUILD: \'1\''));
  assert.ok(rc.includes('run: bash scripts/rc-check/ci.sh faults'));
  assert.ok(rc.indexOf('- *install') < rc.indexOf('Cache the RC check model and clips'));
  assert.ok(rc.indexOf('RC check rows, headless') < rc.indexOf('RC fault rows, headless'));
  assert.ok(read('../../scripts/rc-check/rc-check.mjs').includes('args["retry-wait-minutes"] ?? 10.5'));
});

test('windows-rc runs only the long RC rows in parallel with the Windows setup', () => {
  const checks = job('windows-checks');
  const rc = job('windows-rc');
  for (const absent of ['Cache the RC check model and clips', 'RC check rows, headless', 'RC fault rows, headless']) {
    assert.ok(!checks.includes(absent), `windows-checks still owns ${absent}`);
  }
  for (const present of ['Clippy', 'Build and run Rust tests on Windows']) {
    assert.ok(checks.includes(`name: ${present}`), `windows-checks keeps ${present}`);
  }
  assert.ok(rc.includes('timeout-minutes: 90'));
  const baseline = read('../actions/ggml-cpu-baseline/action.yml');
  for (const lang of ['C', 'CXX']) {
    assert.ok(baseline.includes(`CMAKE_${lang}_FLAGS_RELEASE=-O2 -Ob2 -DNDEBUG\n`), 'Git Bash must not convert /O2 into a path');
  }
  for (const setup of ['- *checkout', '- *ggml', '- *node', '- *rust', '- *target', '- *stage-dlls']) {
    assert.ok(rc.includes(setup), `windows-rc misses ${setup}`);
  }
  assert.ok(rc.includes('uses: Swatinem/rust-cache@'));
  assert.ok(rc.includes('shared-key: windows-x64-tests'));
  assert.ok(rc.includes('save-if: false'));
  assert.ok(rc.includes('env-vars: GGML CMAKE'));
  assert.ok(rc.includes('key: rc-check-base-en-a03779c8-${{ hashFiles(\'scripts/rc-check/clips.json\') }}'));
  assert.ok(rc.includes('run: bash scripts/rc-check/ci.sh\n'));
  assert.ok(rc.includes("RC_CHECK_SKIP_BUILD: '1'"));
  assert.ok(rc.includes('run: bash scripts/rc-check/ci.sh faults'));
  assert.ok(rc.indexOf('RC check rows, headless') < rc.indexOf('RC fault rows, headless'));
});

test('Nano Metal worker cache is exact-keyed to toolchain + sources and never skips verification', () => {
  const bundle = job('macos-bundle');
  const tc = bundle.indexOf('name: Capture Nano Metal toolchain cache key');
  const start = bundle.indexOf('name: Cache Nano Metal worker Cargo target');
  const build = bundle.indexOf('name: Build and test the Nano Metal worker');
  assert.ok(tc >= 0 && start > tc && build > start, 'toolchain hash and worker cache restore before the worker build');
  const toolchainStep = bundle.slice(tc, start);
  for (const probe of [
    'xcodebuild -version',
    'xcrun --sdk macosx --show-sdk-build-version',
    'clang --version',
    'cmake --version',
    'rustc --version',
  ]) {
    assert.ok(toolchainStep.includes(probe), `worker toolchain key misses ${probe}`);
  }
  const cache = bundle.slice(start, build);
  assert.ok(cache.includes('uses: actions/cache@v5'));
  assert.ok(cache.includes('path: tools/cohere-speech-runtime/target'));
  assert.ok(!cache.includes('.upstream'));
  assert.ok(
    !cache.includes('restore-keys:'),
    'worker cache must be exact-key only so stale CMakeCache/upstream options are never restored across source changes',
  );
  for (const input of [
    'rust-toolchain.toml',
    'tools/cohere-speech-runtime/Cargo.toml',
    'tools/cohere-speech-runtime/Cargo.lock',
    'tools/cohere-speech-runtime/build.sh',
    'tools/cohere-speech-runtime/build.rs',
    'tools/cohere-speech-runtime/src/**',
    'tools/cohere-speech-runtime/worker/**',
    'tools/cohere-speech-runtime/native/**',
    'tools/cohere-speech-runtime/include/**',
    'tools/cohere-speech-runtime/tests/**',
    'steps.cohere-worker-toolchain.outputs.hash',
    'aarch64-apple-darwin',
  ]) {
    assert.ok(cache.includes(input), `worker cache key misses ${input}`);
  }
  for (const command of [
    'bash tools/cohere-speech-runtime/build.sh',
    'cargo fmt --check --manifest-path tools/cohere-speech-runtime/Cargo.toml',
    'cargo clippy "${worker[@]}" --all-targets -- -D warnings',
    'cargo test "${worker[@]}"',
    'lipo -archs "$worker" | grep -qx arm64',
    'cmp tools/cohere-speech-runtime/NOTICE src-tauri/target/release/bundle/macos/Voicetypr.app/Contents/Resources/_up_/tools/cohere-speech-runtime/NOTICE',
  ]) {
    assert.ok(bundle.includes(command), `macos-bundle no longer verifies: ${command}`);
  }
  assert.ok(bundle.includes('jq -e \'.type == "ready" and .backend == "metal"\''));
});

test('Windows builds, tests and lints the Cohere CPU worker with MSVC', () => {
  const uses = 'uses: ./.github/actions/cohere-cpu-worker';
  assert.ok(job('windows-checks').includes(uses), 'windows-checks');
  assert.ok(read('../workflows/windows-check.yml').includes(uses), 'windows-check.yml');

  const action = read('../actions/cohere-cpu-worker/action.yml');
  for (const command of [
    '$PSNativeCommandUseErrorActionPreference = $true',
    'pwsh tools/cohere-speech-runtime/native/upstream/fetch.ps1',
    "'--features', 'cpu'",
    'cargo build @crate --bin cohere-worker',
    "-ne 'MaxSpeed'",
    'cargo test @crate',
    'cargo clippy @crate --all-targets -- -D warnings',
  ]) {
    assert.ok(action.includes(command), `cohere-cpu-worker no longer runs: ${command}`);
  }
  assert.doesNotMatch(action, /continue-on-error/);
});

test('rust-speech-cpu fast lanes cover Ubuntu x64 and macOS ARM64', () => {
  for (const [name, runner, timeout] of [
    ['rust-speech-cpu-checks', 'ubuntu-latest', '15'],
    ['rust-speech-cpu-macos', 'macos-15', '20'],
  ]) {
    const lane = job(name);
    assert.ok(lane.includes('if: ${{ inputs.run_rust_speech_cpu_only }}'), name);
    assert.ok(lane.includes(`runs-on: ${runner}`), name);
    assert.ok(lane.includes(`timeout-minutes: ${timeout}`), name);
    assert.ok(lane.includes('components: clippy'), name);
    assert.ok(lane.includes('workspaces: tools/rust-speech-cpu'), name);
    assert.ok(lane.includes('cargo test --manifest-path tools/rust-speech-cpu/Cargo.toml --locked'), name);
    assert.ok(
      lane.includes('cargo clippy --manifest-path tools/rust-speech-cpu/Cargo.toml --all-targets -- -D warnings'),
      name,
    );
    assert.doesNotMatch(lane, /^    needs:|continue-on-error:/m);
  }
});

test('windows build outputs are workspace-sibling and drive-letter agnostic', () => {
  assert.ok(
    native.includes(
      String.raw`$buildRoot = [IO.Path]::GetFullPath((Join-Path $env:GITHUB_WORKSPACE '..\b')).Replace('\', '/')`,
    ),
    'target root resolves beside github.workspace without a drive letter',
  );
  for (const line of [
    'app-target=$appTarget',
    'vulkan-target=$vulkanTarget',
    'local-polish-scratch=$localPolishScratch',
    'CARGO_TARGET_DIR=$appTarget',
    'VOICETYPR_VULKAN_TARGET_DIR=$vulkanTarget',
  ]) {
    assert.ok(native.includes(line), line);
  }

  assert.equal(
    (native.match(/workspaces: src-tauri -> \.\.\/\.\.\/b\/app/g) || []).length,
    4,
    'all four Windows rust-cache definitions cache or restore the workspace-sibling app target',
  );
  assert.ok(job('windows-haswell-sde').includes('shared-key: windows-x64-tests'));
  assert.ok(job('windows-haswell-sde').includes('save-if: false'));
  assert.ok(!native.includes('../../../../b/app'));

  const action = read('../actions/whisper-vulkan/action.yml');
  for (const source of [native, action]) {
    assert.doesNotMatch(source, /D:[\\/]b[\\/]/);
  }

  const bundle = job('windows-bundle');
  for (const expected of [
    'LOCAL_POLISH_SCRATCH: ${{ steps.target.outputs.local-polish-scratch }}',
    'bash scripts/check-cpu-baseline.sh "${{ steps.target.outputs.app-target }}/release/voicetypr.exe" sidecar/whisper-vulkan/dist/whisper-vulkan-sidecar-x86_64-pc-windows-msvc.exe',
    'bash scripts/check-whisper-release-flags.sh "${{ steps.target.outputs.app-target }}/release/build" "${{ steps.target.outputs.vulkan-target }}/release/build"',
    'executable-path: ${{ steps.target.outputs.app-target }}/release/voicetypr.exe',
    'path: ${{ steps.target.outputs.app-target }}/release/voicetypr.exe',
    'path: ${{ steps.target.outputs.app-target }}/release/bundle/nsis/*.exe',
  ]) {
    assert.ok(bundle.includes(expected), expected);
  }
});

test('ci.yml passes booleans that force the full native suite outside scoped PRs', () => {
  const caller = job('native', ci);
  assert.ok(caller.includes('uses: ideaplexa/voicetypr/.github/workflows/native-ci.yml@main'));

  const fullSuite = "github.event_name != 'pull_request'";
  const fullCiLabel = "contains(github.event.pull_request.labels.*.name, 'full-ci')";
  const returnProbeLabel = "contains(github.event.pull_request.labels.*.name, 'return-probe')";
  const pilotBranch = "github.head_ref == 'b9/own-parakeet-v3-pilot'";
  for (const [input, output] of [
    ['run_macos_checks', 'macos_checks_required'],
    ['run_macos_bundle', 'macos_bundle_required'],
    ['run_windows_checks', 'windows_checks_required'],
    ['run_windows_bundle', 'windows_bundle_required'],
    ['run_windows_haswell_sde', 'windows_haswell_sde_required'],
  ]) {
    const line = caller.split('\n').find((candidate) => candidate.trim().startsWith(`${input}:`));
    assert.ok(line, `missing ${input}`);
    assert.ok(line.includes(`${input}: \${{ `), `${input} is an unquoted boolean expression`);
    assert.ok(line.includes(fullSuite), `${input} runs on push and workflow_dispatch`);
    assert.ok(line.includes(fullCiLabel), `${input} runs for full-ci PRs`);
    assert.ok(line.includes(`needs.changes.outputs.${output} == 'true'`), `${input} uses ${output}`);
  }

  for (const winInput of ['run_windows_checks', 'run_windows_bundle', 'run_windows_haswell_sde']) {
    const line = caller.split('\n').find((candidate) => candidate.trim().startsWith(`${winInput}:`));
    assert.ok(line.includes(pilotBranch), `${winInput} forced on pilot branch`);
  }

  const windowsBundle = caller.split('\n').find((line) => line.trim().startsWith('run_windows_bundle:'));
  assert.ok(windowsBundle.includes(returnProbeLabel));

  const rustOnly = caller.split('\n').find((line) => line.trim().startsWith('run_rust_speech_cpu_only:'));
  assert.ok(rustOnly.includes("github.event_name == 'pull_request'"));
  assert.ok(rustOnly.includes('!contains(github.event.pull_request.labels.*.name, \'full-ci\')'));
  assert.ok(rustOnly.includes("needs.changes.outputs.rust_speech_cpu_only == 'true'"));

  for (const guard of [fullCiLabel, returnProbeLabel, pilotBranch, "needs.changes.outputs.native_required != 'false'"]) {
    assert.ok(caller.includes(guard), `native admission includes ${guard}`);
    assert.ok(job('runner-capacity', ci).includes(guard), `runner-capacity includes ${guard}`);
  }
});

test('ci.yml exposes conservative classifier outputs and keeps frontend full-suite escapes', () => {
  const changes = job('changes', ci);
  for (const output of [
    'application_required',
    'frontend_required',
    'native_required',
    'rust_speech_cpu_only',
    'macos_checks_required',
    'windows_checks_required',
    'macos_bundle_required',
    'windows_bundle_required',
    'windows_haswell_sde_required',
  ]) {
    assert.ok(
      changes.includes(`${output}: \${{ steps.classify.outputs.${output} }}`),
      `missing exposed output ${output}`,
    );
  }
  for (const fallbackLine of [
    'application_required=true',
    'frontend_required=true',
    'native_required=true',
    'rust_speech_cpu_only=false',
    'macos_checks_required=true',
    'windows_checks_required=true',
    'macos_bundle_required=true',
    'windows_bundle_required=true',
    'windows_haswell_sde_required=true',
  ]) {
    assert.ok(changes.includes(`echo "${fallbackLine}"`), fallbackLine);
  }

  for (const lane of ['frontend-checks', 'frontend-tests']) {
    const frontend = job(lane, ci);
    assert.ok(frontend.includes("github.event_name != 'pull_request' && needs.changes.outputs.application_required != 'false'"), lane);
    assert.ok(frontend.includes("contains(github.event.pull_request.labels.*.name, 'full-ci')"), lane);
    assert.ok(frontend.includes("needs.changes.outputs.frontend_required != 'false'"), lane);
    assert.ok(frontend.includes('runs-on: ubuntu-latest'), lane);
  }
  const frontendGate = job('frontend', ci);
  assert.ok(frontendGate.includes('needs: [changes, frontend-checks, frontend-tests]'));
  assert.ok(frontendGate.includes("needs.frontend-checks.result == 'success'"));
  assert.ok(frontendGate.includes("needs.frontend-tests.result == 'success'"));
  assert.ok(frontendGate.includes('runs-on: ubuntu-latest'));
  for (const control of ['changes', 'workflow', 'runner-capacity']) {
    assert.ok(job(control, ci).includes('runs-on: ubuntu-latest'), control);
  }
  assert.ok(job('build-macos-intel', ci).includes('runs-on: macos-15-intel'));
  assert.match(
    ci,
    /run-name: \$\{\{ github\.event_name == 'workflow_dispatch' && inputs\.use_depot_macos && 'CI \(Depot macOS release check\)' \|\| 'CI' \}\}/,
  );
  assert.match(
    ci,
    /use_depot_macos:\n\s+description: 'Release check only: use Depot macOS arm64 \(depot-macos-26\) instead of macos-15'\n\s+required: false\n\s+default: false\n\s+type: boolean/,
  );
  assert.ok(
    job('runner-capacity', ci).includes(
      "USE_DEPOT_MACOS: ${{ github.event_name == 'workflow_dispatch' && inputs.use_depot_macos || 'false' }}",
    ),
  );
  assert.ok(!native.includes('use_depot_macos:\n'), 'native-ci.yml must not accept a caller workflow_call runner input');
});

test('both Vulkan consumers use the checked binary and retain compiler evidence on a cache hit', () => {
  const action = read('../actions/whisper-vulkan/action.yml');
  const binary = 'sidecar/whisper-vulkan/dist/whisper-vulkan-sidecar-x86_64-pc-windows-msvc.exe';
  for (const lane of ['windows-bundle', 'windows-haswell-sde']) {
    assert.ok(job(lane).includes('uses: ./.github/actions/whisper-vulkan'));
    assert.ok(job(lane).includes(binary));
  }
  assert.ok(!release.includes('uses: ./.github/actions/whisper-vulkan'));
  assert.match(job('windows-haswell-sde'), /require-runtime: 'true'/);
  assert.doesNotMatch(action, /restore-keys:/);
  const cache = action.split('uses: actions/cache@v5')[1].split('    - name:')[0];
  for (const input of ['sidecar/whisper-vulkan/**', 'transcript-text/**', 'vulkan-device-select/**',
    'env.VULKAN_RUNTIME_VERSION', 'env.VOICETYPR_VULKAN_TARGET_DIR', 'steps.baseline.outputs.hash', binary,
    'sidecar.sha256', 'CMakeCache.txt', 'ggml-cpu.vcxproj', 'whisper.vcxproj']) {
    assert.ok(cache.includes(input), input);
  }
  assert.match(action, /Build Whisper Vulkan sidecar\n      if: steps.sidecar.outputs.cache-hit != 'true'/);
  assert.ok(action.includes('CARGO_TARGET_DIR: ${{ env.VOICETYPR_VULKAN_TARGET_DIR }}'));
  assert.ok(action.includes('bash scripts/check-whisper-release-flags.sh "$VOICETYPR_VULKAN_TARGET_DIR/release/build"'));
});

test('stop-stage label admits the Windows bundle and runs its preview with app-local DLLs', () => {
  const label = "contains(github.event.pull_request.labels.*.name, 'stop-stage')";
  const caller = job('native', ci);
  assert.ok(caller.split('    uses:')[0].includes(label));
  assert.ok(caller.split('\n').find((line) => line.trim().startsWith('run_windows_bundle:')).includes(label));
  assert.ok(job('runner-capacity', ci).includes(label));
  const rows = job('stop-stage-rows');
  assert.ok(rows.includes(label));
  assert.match(rows, /needs: build-windows[\s\S]*runs-on: windows-2022/);
  assert.match(job('windows-bundle'), /name: stop-stage-runtime\s+path: src-tauri\/windows\/resources\/vcredist\/\*\.dll/);
  for (const artifact of ['ci-windows-x64-preview', 'stop-stage-runtime']) {
    assert.ok(rows.includes(`name: ${artifact}\n          path: \${{ runner.temp }}/stop-stage-app`));
  }
  assert.doesNotMatch(rows, /[A-Za-z]:[\\/](?!\/)/);
});

test('PRs skip the 10.5-min faultDisk sleep while pushes, schedules, dispatches and full-ci keep it', () => {
  const expectedExpr =
    "RC_CHECK_RETRY_WAIT_MINUTES: ${{ github.event_name == 'pull_request' && !contains(github.event.pull_request.labels.*.name, 'full-ci') && '0' || '' }}";
  for (const lane of ['macos-rc', 'windows-rc']) {
    assert.ok(job(lane).includes(expectedExpr), `${lane} sets PR-only RC_CHECK_RETRY_WAIT_MINUTES`);
  }
  const ciSh = read('../../scripts/rc-check/ci.sh');
  assert.ok(ciSh.includes('if [ -n "${RC_CHECK_RETRY_WAIT_MINUTES:-}" ]; then'));
  assert.ok(ciSh.includes('--retry-wait-minutes "$RC_CHECK_RETRY_WAIT_MINUTES"'));
  assert.ok(ci.includes('schedule:\n') && ci.includes("- cron: '0 4 * * *'"));
  const workflowJob = job('workflow', ci);
  assert.ok(workflowJob.includes("if: ${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}"));
  assert.ok(workflowJob.includes('run: sleep 180'));
});

test('pinned Windows CI downloads retry transfers but fail closed on a hash mismatch', () => {
  for (const [file, variables] of [
    ['check-ivy-bridge.ps1', ['SDE', 'JFK']],
    ['check-haswell-whisper.ps1', ['SDE', 'JFK', 'MODEL']],
  ]) {
    const script = read(`../../scripts/${file}`);
    for (const name of variables) {
      assert.match(
        script,
        new RegExp(`^Get-Pinned -Url \\$env:${name}_URL -Sha256 \\$env:${name}_SHA256 `, 'm'),
        `${file} downloads ${name} through Get-Pinned`,
      );
    }
    assert.equal(script.match(/Invoke-WebRequest/g).length, 1, `${file} has no bare download`);

    const body = script.match(/^function Get-Pinned \{[\s\S]*?^\}$/m)[0];
    assert.match(body, /\[int\]\$MaxAttempts = 4\)/, file);
    assert.match(body, /for \(\$attempt = 1; \$attempt -le \$MaxAttempts; \$attempt\+\+\)/, file);
    assert.match(
      body,
      /Remove-Item -LiteralPath \$Path [^\n]*\n\s*try \{\s*Invoke-WebRequest -Uri \$Url -OutFile \$Path -TimeoutSec \$Seconds\s*break\s*\} catch \{\s*Remove-Item -LiteralPath \$Path /,
      `${file} removes partial files before and after a failed attempt`,
    );
    assert.match(
      body,
      /attempt \$attempt\/\$MaxAttempts failed: [^\n]*\n\s*if \(\$attempt -eq \$MaxAttempts\) \{ throw \}\s*Start-Sleep -Seconds \(5 \* \$attempt\)\s*\}\s*\}\s*if \(\(Get-FileHash /,
      `${file} backs off, rethrows the last failure and hashes only after the retry loop`,
    );
    assert.match(
      body,
      /-ne \$Sha256\) \{\s*Remove-Item -LiteralPath \$Path [^\n]*\n\s*throw "SHA-256 mismatch for \$name"\s*\}/,
      `${file} deletes the unverified file and throws`,
    );
  }
});

test('automatic CI uses only standard GitHub runners and main still saves native caches', () => {
  for (const workflow of [ci, native, read('../workflows/ci-runner-retry.yml')]) {
    const runners = [...workflow.matchAll(/^    runs-on: (.+)$/gm)].map((match) => match[1]);
    assert.ok(runners.length);
    for (const runner of runners) {
      assert.ok(['ubuntu-latest', 'windows-2022', 'macos-15', 'macos-15-intel', MACOS_ARM64_RUNNER].includes(runner), runner);
    }
  }
  for (const lane of ['macos-checks', 'macos-bundle', 'windows-checks', 'windows-bundle']) {
    assert.ok(job(lane).includes("save-if: ${{ github.ref == 'refs/heads/main'"), lane);
  }
  const changes = job('changes', ci);
  assert.ok(changes.includes('github.event.pull_request.base.sha || github.event.before'));
  assert.ok(changes.includes('diff_range=("$BASE_SHA" "$HEAD_SHA")'));
  assert.ok(changes.includes('diff_range=("$BASE_SHA...$HEAD_SHA")'));
  assert.ok(changes.includes('git diff --no-renames --name-only -z'));
});

test('capacity recovery also sees failed frontend jobs when native was skipped', () => {
  const capacity = job('runner-capacity', ci);
  assert.ok(capacity.includes('needs: [changes, workflow, frontend-checks, frontend-tests, frontend, native, build-macos-intel]'));
  assert.ok(capacity.includes("contains(needs.*.result, 'failure') || contains(needs.*.result, 'cancelled')"));
  assert.ok(capacity.includes('RETRY_REF: ${{ github.event.repository.default_branch }}'));
});
