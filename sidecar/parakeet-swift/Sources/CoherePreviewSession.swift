import AVFoundation
import FluidAudio
import Foundation
import os

/// Process-wide admission for Cohere Core ML inference. Core ML model state is
/// shared by preview sessions and authoritative transcriptions, so at most one
/// prediction may be inside it at once. Preview passes never wait here: when a
/// cancelled session's uncooperative prediction outlives teardown, later
/// preview passes skip until audio arrives again. Authoritative transcription
/// waits for the one holder to leave.
actor CohereInferenceGate {
    private var busy = false

    func tryAcquire() -> Bool {
        guard !busy else { return false }
        busy = true
        return true
    }

    func acquire() async throws {
        while !tryAcquire() {
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    func release() {
        busy = false
    }

    func isBusy() -> Bool {
        busy
    }
}

/// Tentative-only live preview for Cohere Transcribe 2 Nano. The preview is
/// deliberately not authoritative: it has no committed prefix, emits only
/// unconfirmed text, and Stop/Cancel never starts a final preview decode.
actor CoherePreviewSession {
    typealias Transcriber = ([Float]) async throws -> String
    typealias PartialEmitter = @Sendable (String, Bool) -> Void

    private struct TerminationState {
        var requested = false
        var generation: UInt64 = 0
    }

    static let sampleRate = 16_000
    static let minimumNewSamples = 12_000 // 0.75 s at 16 kHz.
    static let maximumBufferedSamples = 20 * sampleRate

    private var pcm: [Float] = []
    private var newSamplesSincePassStart = 0
    private var terminal = false
    private var inFlight = false
    private var decodeTask: Task<Void, Never>?

    private let thermal: @Sendable () -> ProcessInfo.ThermalState
    private let transcribe: Transcriber
    private let emitPartial: PartialEmitter
    private let inferenceGate: CohereInferenceGate
    private let converter = AudioConverter()
    private let terminationState = OSAllocatedUnfairLock(initialState: TerminationState())

    init(
        transcriber: @escaping Transcriber,
        emitPartial: @escaping PartialEmitter,
        inferenceGate: CohereInferenceGate,
        thermal: @escaping @Sendable () -> ProcessInfo.ThermalState = { .nominal }
    ) {
        self.thermal = thermal
        self.transcribe = transcriber
        self.emitPartial = emitPartial
        self.inferenceGate = inferenceGate
    }

    init(
        pipeline: CoherePipeline,
        models: CoherePipeline.LoadedModels,
        language: CohereAsrConfig.Language?,
        encoder: JSONEncoder,
        inferenceGate: CohereInferenceGate
    ) {
        self.init(
            transcriber: { samples in
                let result = try await withLibraryStdoutRedirected {
                    try await pipeline.transcribeLong(
                        audio: samples,
                        models: models,
                        language: language,
                        chunking: language == nil ? .pauseAligned() : .automatic
                    )
                }
                return result.text
            },
            emitPartial: { text, isConfirmed in
                ParakeetSidecar.sendResponse(
                    StreamPartialResponse(text: text, isConfirmed: isConfirmed, confidence: 0.0),
                    encoder: encoder
                )
            },
            inferenceGate: inferenceGate,
            thermal: { ProcessInfo.processInfo.thermalState }
        )
    }

    static func supports(_ model: SupportedModel, isLegacy: Bool) -> Bool {
        guard case .cohere(let cohere) = model else { return false }
        return cohere.isNano && !isLegacy
    }

    func ingestSamples(_ buffer: AVAudioPCMBuffer) async {
        guard !terminal, !terminationRequested else { return }
        guard let resampled = try? converter.resampleBuffer(buffer), !resampled.isEmpty else {
            log("⚠️ cohere_preview: failed to resample audio chunk; skipping")
            return
        }
        appendResampledSamples(resampled)
    }

    func ingestResampledSamplesForHarness(_ samples: [Float]) {
        guard !terminal, !terminationRequested else { return }
        appendResampledSamples(samples)
    }

    private func appendResampledSamples(_ samples: [Float]) {
        pcm.append(contentsOf: samples)
        if pcm.count > Self.maximumBufferedSamples {
            pcm.removeFirst(pcm.count - Self.maximumBufferedSamples)
        }
        newSamplesSincePassStart += samples.count
        startPassIfNeeded()
    }

    private func startPassIfNeeded() {
        guard !terminal, !terminationRequested, !inFlight,
              newSamplesSincePassStart >= Self.minimumNewSamples,
              pcm.count >= Self.minimumNewSamples else { return }
        switch thermal() {
        case .critical: return
        case .serious where newSamplesSincePassStart < 2 * Self.minimumNewSamples: return
        default: break
        }
        inFlight = true
        newSamplesSincePassStart = 0
        let generation = terminationState.withLock { $0.generation }
        let snapshot = pcm
        decodeTask = Task {
            await self.runPass(snapshot: snapshot, generation: generation)
        }
    }

    func bufferedForHarness() -> Bool { !inFlight && newSamplesSincePassStart > 0 }

    private var terminationRequested: Bool {
        terminationState.withLock { $0.requested }
    }

    private func isLive(generation: UInt64) -> Bool {
        guard !terminal else { return false }
        return terminationState.withLock { state in
            !state.requested && state.generation == generation
        }
    }

    private func runPass(snapshot: [Float], generation: UInt64) async {
        guard isLive(generation: generation), !Task.isCancelled else {
            completePass(generation: generation)
            return
        }
        guard await inferenceGate.tryAcquire() else {
            // Another preview or the authoritative transcription owns Core ML.
            // Drop this pass; newer audio starts the next one instead of
            // queueing overlapping predictions.
            completePass(generation: generation)
            return
        }
        var text: String?
        var transcriptionError: (any Error)?
        do {
            text = try await transcribe(snapshot)
        } catch {
            transcriptionError = error
        }
        await inferenceGate.release()

        if let transcriptionError {
            if isLive(generation: generation), !Task.isCancelled {
                log("⚠️ cohere_preview: transcribe failed: \((transcriptionError as NSError).domain) code: \((transcriptionError as NSError).code)")
            }
            completePass(generation: generation)
            return
        }
        guard let text, isLive(generation: generation), !Task.isCancelled else {
            completePass(generation: generation)
            return
        }
        let tentative = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if !tentative.isEmpty {
            emitTentativeIfLive(tentative, generation: generation)
        }
        completePass(generation: generation)
    }

    /// The termination request and the protocol emission share one synchronous
    /// lock. Once that request wins the lock, no partial from this session can
    /// begin its check-and-write afterward; a partial already writing finishes
    /// first, so termination never returns ahead of a torn write.
    private func emitTentativeIfLive(_ tentative: String, generation: UInt64) {
        guard !terminal else { return }
        terminationState.withLock { state in
            guard !state.requested, state.generation == generation else { return }
            emitPartial(tentative, false)
        }
    }

    private func completePass(generation: UInt64) {
        inFlight = false
        decodeTask = nil
        guard isLive(generation: generation) else { return }
        startPassIfNeeded()
    }

    /// Ends preview work without a final decode. The one already-running pass
    /// is cancelled cooperatively and awaited only up to a short bound; any
    /// outliving inference is generation-fenced and can never emit.
    nonisolated func requestTermination() {
        terminationState.withLock { state in
            guard !state.requested else { return }
            state.requested = true
            state.generation &+= 1
        }
    }

    nonisolated func finish() async {
        requestTermination()
        await terminate()
    }

    nonisolated func cancel() async {
        requestTermination()
        await terminate()
    }

    private func terminate() async {
        guard !terminal else { return }
        terminal = true
        decodeTask?.cancel()
        let deadline = ContinuousClock.now.advanced(by: .milliseconds(750))
        while inFlight, ContinuousClock.now < deadline, !Task.isCancelled {
            try? await Task.sleep(for: .milliseconds(10))
        }
        pcm.removeAll()
        newSamplesSincePassStart = 0
        decodeTask = nil
    }

    func bufferedSampleCountForHarness() -> Int {
        pcm.count
    }
}

@MainActor
extension ParakeetSidecar {
    /// Runs authoritative Cohere inference only after any active preview is
    /// terminal and the process-wide Core ML slot is free. The release runs on
    /// both outcomes so a failed transcription cannot poison later sessions.
    static func withAuthoritativeCohereInference<T>(
        gate: CohereInferenceGate = cohereInferenceGate,
        operation: @MainActor () async throws -> T
    ) async throws -> T {
        if let session = activeStreamSession,
           case .coherePreview(let previewSession) = session.engine
        {
            session.finalizationCancelled = true
            session.finalizationTask?.cancel()
            activeStreamSession = nil
            await previewSession.cancel()
        }
        try await gate.acquire()
        do {
            let value = try await operation()
            await gate.release()
            return value
        } catch {
            await gate.release()
            throw error
        }
    }

    /// Starts a Nano preview stream or cleanly declines it. The install-generation
    /// gate lives here so a legacy v3 Nano can still dictate final-only without
    /// failing the take.
    static func startCoherePreviewStream(
        command: [String: Any],
        sampleRate: Double,
        channels: Int,
        encoder: JSONEncoder
    ) {
        guard let pipeline = coherePipeline, let models = cohereModels else {
            sendError(
                "model_not_loaded",
                message: "Cohere engine is not initialized for preview streaming",
                encoder: encoder
            )
            return
        }
        guard !cohereLoadedIsLegacy else {
            sendError(
                "stream_preview_unavailable",
                message: "This Cohere Nano installation is an earlier generation; live preview requires the current Nano download.",
                encoder: encoder
            )
            return
        }
        let language = voiceTyprLanguageCode(command["language"] as? String)
            .flatMap(CohereAsrConfig.Language.init(rawValue:))
        let preview = CoherePreviewSession(
            pipeline: pipeline,
            models: models,
            language: language,
            encoder: encoder,
            inferenceGate: cohereInferenceGate
        )
        activeStreamSession = ActiveStreamSession(
            engine: .coherePreview(preview),
            sampleRate: sampleRate,
            channels: channels,
            encoder: encoder
        )
        sendResponse(StreamStartedResponse(languageApplied: language?.rawValue), encoder: encoder)
    }

    /// Preview finalization only stops and fences work. It is never a final
    /// transcription decode, so cancel_stream must be able to win.
    static func finalizeCoherePreviewStream(
        session: ActiveStreamSession,
        previewSession: CoherePreviewSession,
        encoder: JSONEncoder
    ) {
        guard session.finalizationTask == nil else {
            sendError("stream_busy", message: "Stream finalization is already in progress", encoder: encoder)
            return
        }
        previewSession.requestTermination()
        session.finalizationTask = Task { @MainActor in
            defer { session.finalizationTask = nil }
            await previewSession.finish()
            guard ActiveStreamSession.shouldSendFinal(
                isCurrent: activeStreamSession === session,
                wasCancelled: session.finalizationCancelled,
                taskCancelled: Task.isCancelled
            ) else { return }
            activeStreamSession = nil
            session.forwarder?.cancel()
            sendResponse(StreamFinalResponse(text: "", finalDrained: false), encoder: encoder)
        }
    }
}

enum CoherePreviewHarness {
    actor Control {
        private(set) var calls = 0
        private var active = 0
        private(set) var maxActive = 0
        private var gateOpen = false

        func begin() -> Int {
            calls += 1
            active += 1
            maxActive = max(maxActive, active)
            return calls
        }

        func end() {
            active -= 1
        }

        func openGate() {
            gateOpen = true
        }

        func isGateOpen() -> Bool {
            gateOpen
        }

        func callCount() -> Int {
            calls
        }

        func maxActiveCount() -> Int {
            maxActive
        }

        func activeCount() -> Int {
            active
        }
    }

    actor Recorder {
        private var items: [(String, Bool)] = []

        func record(_ text: String, confirmed: Bool) {
            items.append((text, confirmed))
        }

        func snapshot() -> [(String, Bool)] {
            items
        }
    }

    private static func waitUntil(_ condition: @escaping () async -> Bool, timeoutMs: Int = 2_000) async -> Bool {
        let deadline = ContinuousClock.now.advanced(by: .milliseconds(timeoutMs))
        while ContinuousClock.now < deadline {
            if await condition() { return true }
            try? await Task.sleep(for: .milliseconds(5))
        }
        return await condition()
    }

    private static func feed(_ session: CoherePreviewSession, seconds: Double) async {
        await session.ingestResampledSamplesForHarness(
            Array(repeating: Float(0), count: Int(seconds * Double(CoherePreviewSession.sampleRate)))
        )
    }

    private static func blockingTranscriber(
        _ control: Control,
        text: String,
        blockFirstCall: Bool = true,
        cooperativeCancel: Bool = true
    ) -> CoherePreviewSession.Transcriber {
        { _ in
            let call = await control.begin()
            if blockFirstCall && call == 1 {
                while await !control.isGateOpen() {
                    if cooperativeCancel && Task.isCancelled {
                        await control.end()
                        throw CancellationError()
                    }
                    try? await Task.sleep(for: .milliseconds(5))
                }
            }
            try? await Task.sleep(for: .milliseconds(5))
            if cooperativeCancel && Task.isCancelled {
                await control.end()
                throw CancellationError()
            }
            await control.end()
            return text
        }
    }

    static func run() async {
        var failures = 0
        func check(_ name: String, _ ok: Bool, detail: String = "") {
            let failureDetail = !ok && !detail.isEmpty ? " — \(detail)" : ""
            fputs("\(ok ? "PASS" : "FAIL") \(name)\(failureDetail)\n", stderr)
            if !ok { failures += 1 }
        }

        do {
            let heat = OSAllocatedUnfairLock(initialState: ProcessInfo.ThermalState.critical)
            let control = Control()
            let session = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "preview"),
                emitPartial: { _, _ in },
                inferenceGate: CohereInferenceGate(),
                thermal: { heat.withLock { $0 } }
            )
            await feed(session, seconds: 0.8)
            heat.withLock { $0 = .serious }
            await feed(session, seconds: 0.4)
            let delayed = await session.bufferedForHarness()
            await feed(session, seconds: 0.4)
            let started = await waitUntil { await control.callCount() == 1 }
            heat.withLock { $0 = .critical }
            await feed(session, seconds: 2)
            await control.openGate()
            await session.finish()
            let calls = await control.callCount()
            check("heat_changes_mid_take_without_final_catchup", delayed && started && calls == 1)
        }

        // Single-flight and coalescing: a burst behind one blocked pass creates
        // exactly one follow-up pass, never one queued pass per chunk.
        do {
            let control = Control()
            let recorder = Recorder()
            let session = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "preview"),
                emitPartial: { text, confirmed in Task { await recorder.record(text, confirmed: confirmed) } },
                inferenceGate: CohereInferenceGate()
            )
            await feed(session, seconds: 0.8)
            let started = await waitUntil { await control.callCount() == 1 }
            for _ in 0..<9 {
                await feed(session, seconds: 0.1)
            }
            await control.openGate()
            let finished = await waitUntil {
                let calls = await control.callCount()
                let maxActive = await control.maxActiveCount()
                return calls == 2 && maxActive == 1
            }
            try? await Task.sleep(for: .milliseconds(100))
            let calls = await control.callCount()
            let emissions = await recorder.snapshot()
            check("single_flight_burst_coalesces_to_one_followup", started && finished && calls == 2,
                  detail: "started=\(started) calls=\(calls) maxActive=\(await control.maxActiveCount())")
            check("burst_emissions_are_tentative_only", emissions.allSatisfy { !$0.1 })
            await session.cancel()
        }

        // Exact surface text after trimming: no token rewriting, inserted word
        // spaces, punctuation normalization, or CJK corruption by the preview layer.
        do {
            let control = Control()
            let recorder = Recorder()
            let cjk = "  こんにちは、世界！  "
            let session = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: cjk, blockFirstCall: false),
                emitPartial: { text, confirmed in Task { await recorder.record(text, confirmed: confirmed) } },
                inferenceGate: CohereInferenceGate()
            )
            await feed(session, seconds: 0.8)
            let emitted = await waitUntil { await !recorder.snapshot().isEmpty }
            let emissions = await recorder.snapshot()
            check("cjk_and_punctuation_verbatim", emitted && emissions.count == 1
                  && emissions[0].0 == "こんにちは、世界！" && emissions[0].1 == false,
                  detail: String(reflecting: emissions))
            await session.cancel()
        }

        // Cancel is terminal immediately: pending coalesced work is discarded,
        // no partial crosses the generation fence, and the bounded wait returns promptly.
        do {
            let control = Control()
            let recorder = Recorder()
            let session = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "stale", cooperativeCancel: false),
                emitPartial: { text, confirmed in Task { await recorder.record(text, confirmed: confirmed) } },
                inferenceGate: CohereInferenceGate()
            )
            await feed(session, seconds: 0.8)
            _ = await waitUntil { await control.callCount() == 1 }
            for _ in 0..<8 {
                await feed(session, seconds: 0.1)
            }
            let started = Date()
            await session.cancel()
            let cancelMs = Date().timeIntervalSince(started) * 1_000
            await control.openGate()
            await feed(session, seconds: 1.0)
            try? await Task.sleep(for: .milliseconds(100))
            let calls = await control.callCount()
            let emissions = await recorder.snapshot()
            check("cancel_discards_pending_work_and_emits_nothing", calls == 1 && emissions.isEmpty,
                  detail: "calls=\(calls) emissions=\(emissions.count)")
            check("cancel_returns_promptly", cancelMs < 1_000, detail: "ms=\(cancelMs)")
        }

        // Stop finalization is not a second-class final transcription path: it
        // never starts another preview decode and reports no preview text.
        do {
            let control = Control()
            let recorder = Recorder()
            let session = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "only preview", blockFirstCall: false),
                emitPartial: { text, confirmed in Task { await recorder.record(text, confirmed: confirmed) } },
                inferenceGate: CohereInferenceGate()
            )
            await feed(session, seconds: 0.8)
            _ = await waitUntil { await control.callCount() == 1 }
            _ = await waitUntil { await !recorder.snapshot().isEmpty }
            await feed(session, seconds: 0.4)
            await session.finish()
            try? await Task.sleep(for: .milliseconds(100))
            let calls = await control.callCount()
            let emissions = await recorder.snapshot()
            check("finish_runs_zero_extra_final_decode", calls == 1 && emissions.count == 1,
                  detail: "calls=\(calls) emissions=\(emissions.count)")
        }

        // A stale pass finishing after cancel cannot leak into the next session.
        do {
            let firstControl = Control()
            let firstRecorder = Recorder()
            let first = CoherePreviewSession(
                transcriber: blockingTranscriber(firstControl, text: "stale from first", cooperativeCancel: false),
                emitPartial: { text, confirmed in Task { await firstRecorder.record(text, confirmed: confirmed) } },
                inferenceGate: CohereInferenceGate()
            )
            await feed(first, seconds: 0.8)
            _ = await waitUntil { await firstControl.callCount() == 1 }
            await first.cancel()
            await firstControl.openGate()

            let secondControl = Control()
            let secondRecorder = Recorder()
            let second = CoherePreviewSession(
                transcriber: blockingTranscriber(secondControl, text: "fresh second", blockFirstCall: false),
                emitPartial: { text, confirmed in Task { await secondRecorder.record(text, confirmed: confirmed) } },
                inferenceGate: CohereInferenceGate()
            )
            await feed(second, seconds: 0.8)
            _ = await waitUntil { await !secondRecorder.snapshot().isEmpty }
            try? await Task.sleep(for: .milliseconds(100))
            let firstEmissions = await firstRecorder.snapshot()
            let secondEmissions = await secondRecorder.snapshot()
            check("back_to_back_sessions_never_leak_stale_partials", firstEmissions.isEmpty
                  && secondEmissions.count == 1 && secondEmissions[0].0 == "fresh second",
                  detail: "first=\(firstEmissions.count) second=\(String(reflecting: secondEmissions))")
            await second.cancel()
        }

        // Current Nano installs are eligible; legacy v3 Nano and Full 2.0 are not.
        check("legacy_v3_and_full_decline_preview",
              CoherePreviewSession.supports(.cohere(.nano8bit), isLegacy: false)
                  && CoherePreviewSession.supports(.cohere(.nanoFull), isLegacy: false)
                  && !CoherePreviewSession.supports(.cohere(.nano8bit), isLegacy: true)
                  && !CoherePreviewSession.supports(.cohere(.nanoFull), isLegacy: true)
                  && !CoherePreviewSession.supports(.cohere(.full8bit), isLegacy: false)
                  && !CoherePreviewSession.supports(.cohere(.full), isLegacy: false))

        // Cross-session passes share one Core ML slot. While the first
        // session's uncooperative prediction outlives the 750 ms teardown
        // bound, the next session's pass is dropped instead of overlapping;
        // once the holder exits, fresh audio can decode normally.
        do {
            let control = Control()
            let sharedGate = CohereInferenceGate()
            let firstRecorder = Recorder()
            let first = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "stale shared", cooperativeCancel: false),
                emitPartial: { text, confirmed in Task { await firstRecorder.record(text, confirmed: confirmed) } },
                inferenceGate: sharedGate
            )
            await feed(first, seconds: 0.8)
            let firstStarted = await waitUntil { await control.callCount() == 1 }
            await first.cancel()

            let secondRecorder = Recorder()
            let second = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "fresh shared", blockFirstCall: false),
                emitPartial: { text, confirmed in Task { await secondRecorder.record(text, confirmed: confirmed) } },
                inferenceGate: sharedGate
            )
            await feed(second, seconds: 0.8)
            try? await Task.sleep(for: .milliseconds(100))
            let callsWhileFirstBlocked = await control.callCount()
            await control.openGate()
            let firstExited = await waitUntil { await control.activeCount() == 0 }
            let gateReleased = await waitUntil {
                let busy = await sharedGate.isBusy()
                return !busy
            }
            await feed(second, seconds: 0.8)
            let secondRan = await waitUntil { await control.callCount() == 2 }
            let secondEmitted = await waitUntil { await !secondRecorder.snapshot().isEmpty }
            let maxActive = await control.maxActiveCount()
            let firstEmissions = await firstRecorder.snapshot()
            let secondEmissions = await secondRecorder.snapshot()
            check("shared_inference_gate_prevents_cross_session_overlap",
                  firstStarted && callsWhileFirstBlocked == 1 && firstExited && gateReleased
                      && secondRan && secondEmitted && maxActive == 1 && firstEmissions.isEmpty
                      && secondEmissions.count == 1 && secondEmissions[0].0 == "fresh shared",
                  detail: "started=\(firstStarted) callsWhileBlocked=\(callsWhileFirstBlocked) firstExited=\(firstExited) gateReleased=\(gateReleased) maxActive=\(maxActive) first=\(firstEmissions.count) second=\(String(reflecting: secondEmissions))")
            await second.cancel()
        }

        // Authoritative Cohere transcription preempts an active Cohere preview
        // session directly through the protocol admission gate (not rejected as
        // stream_busy), cancels and clears activeStreamSession itself, waits for
        // the lingering preview prediction to exit, and enters Core ML only after
        // the slot is free.
        do {
            let control = Control()
            let sharedGate = CohereInferenceGate()
            let recorder = Recorder()
            let preview = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "stale before authoritative", cooperativeCancel: false),
                emitPartial: { text, confirmed in Task { await recorder.record(text, confirmed: confirmed) } },
                inferenceGate: sharedGate
            )
            let (transcribeAllowed, unloadBlocked, startBlocked) = await MainActor.run {
                let active = ActiveStreamSession(
                    engine: .coherePreview(preview),
                    sampleRate: 16_000,
                    channels: 1,
                    encoder: JSONEncoder()
                )
                activeStreamSession = active
                return (
                    !ParakeetSidecar.isHeavyCommandBlockedDuringStream("transcribe", activeSession: active),
                    ParakeetSidecar.isHeavyCommandBlockedDuringStream("unload_model", activeSession: active),
                    ParakeetSidecar.isHeavyCommandBlockedDuringStream("start_stream", activeSession: active)
                )
            }

            await feed(preview, seconds: 0.8)
            let previewStarted = await waitUntil { await control.callCount() == 1 }

            let authoritativeTask = Task {
                try await ParakeetSidecar.withAuthoritativeCohereInference(gate: sharedGate) {
                    try await blockingTranscriber(control, text: "authoritative", blockFirstCall: false)([])
                }
            }
            try? await Task.sleep(for: .milliseconds(100))
            let sessionCleared = await MainActor.run { activeStreamSession == nil }
            let callsWhilePreviewBlocked = await control.callCount()
            await control.openGate()
            let authoritativeResult = try? await authoritativeTask.value
            await MainActor.run { activeStreamSession = nil }
            let calls = await control.callCount()
            let maxActive = await control.maxActiveCount()
            let emissions = await recorder.snapshot()
            check("authoritative_transcription_preempts_active_preview_and_waits_for_gate",
                  transcribeAllowed && unloadBlocked && startBlocked && previewStarted
                      && sessionCleared && callsWhilePreviewBlocked == 1 && calls == 2
                      && maxActive == 1 && authoritativeResult == "authoritative" && emissions.isEmpty,
                  detail: "allow=\(transcribeAllowed) unload=\(unloadBlocked) start=\(startBlocked) started=\(previewStarted) cleared=\(sessionCleared) callsWhileBlocked=\(callsWhilePreviewBlocked) calls=\(calls) maxActive=\(maxActive) result=\(String(reflecting: authoritativeResult))")
        }

        // A partial already inside its check-and-write critical section owns
        // the same synchronous lock as termination. Cancel cannot return in the
        // middle of that write, and after it returns no further partial exists.
        do {
            let control = Control()
            let sharedGate = CohereInferenceGate()
            let emitStarted = OSAllocatedUnfairLock(initialState: false)
            let finishEmit = DispatchSemaphore(value: 0)
            let emittedCount = OSAllocatedUnfairLock(initialState: 0)
            let emitFinished = OSAllocatedUnfairLock(initialState: false)
            let emitFinishedWhenCancelFinished = OSAllocatedUnfairLock(initialState: false)
            let cancelStarted = OSAllocatedUnfairLock(initialState: false)
            let cancelFinished = OSAllocatedUnfairLock(initialState: false)
            let session = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "racing partial", blockFirstCall: false),
                emitPartial: { _, _ in
                    emitStarted.withLock { $0 = true }
                    finishEmit.wait()
                    emittedCount.withLock { $0 += 1 }
                    emitFinished.withLock { $0 = true }
                },
                inferenceGate: sharedGate
            )
            await feed(session, seconds: 0.8)
            let emitBegan = await waitUntil { emitStarted.withLock { $0 } }
            let cancelTask = Task {
                cancelStarted.withLock { $0 = true }
                await session.cancel()
                emitFinishedWhenCancelFinished.withLock { $0 = emitFinished.withLock { $0 } }
                cancelFinished.withLock { $0 = true }
            }
            let cancellationStarted = await waitUntil { cancelStarted.withLock { $0 } }
            // Outlast the 750 ms teardown bound while the emission still owns
            // the lock. A terminating implementation that only fences after
            // terminate() would already have returned here; the fixed lock
            // ordering cannot even finish requesting termination yet.
            try? await Task.sleep(for: .milliseconds(900))
            let finishedWhileEmitBlocked = cancelFinished.withLock { $0 }
            finishEmit.signal()
            await cancelTask.value
            let emissionsAfterCancel = emittedCount.withLock { $0 }
            let emitFinishedBeforeCancel = emitFinishedWhenCancelFinished.withLock { $0 }
            check("terminate_cannot_interleave_check_and_emit",
                  emitBegan && cancellationStarted && !finishedWhileEmitBlocked
                      && emissionsAfterCancel == 1 && emitFinishedBeforeCancel,
                  detail: "emitBegan=\(emitBegan) cancellationStarted=\(cancellationStarted) finishedWhileBlocked=\(finishedWhileEmitBlocked) emissions=\(emissionsAfterCancel) emitFinishedBeforeCancel=\(emitFinishedBeforeCancel)")
        }

        // Preview memory stays bounded to the rolling 20 s window.
        do {
            let control = Control()
            let recorder = Recorder()
            let session = CoherePreviewSession(
                transcriber: blockingTranscriber(control, text: "bounded", blockFirstCall: false),
                emitPartial: { text, confirmed in Task { await recorder.record(text, confirmed: confirmed) } },
                inferenceGate: CohereInferenceGate()
            )
            await feed(session, seconds: 21.0)
            let count = await session.bufferedSampleCountForHarness()
            check("preview_buffer_is_bounded_to_twenty_seconds", count == CoherePreviewSession.maximumBufferedSamples,
                  detail: "count=\(count)")
            await session.cancel()
        }

        fputs("cohere_preview_harness: \(failures == 0 ? "ok" : "\(failures) failure(s)")\n", stderr)
        exit(failures == 0 ? 0 : 1)
    }
}
