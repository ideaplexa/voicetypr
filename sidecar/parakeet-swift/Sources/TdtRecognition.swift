import FluidAudio
import Foundation

struct StatusResponse: Encodable {
    let type: String = "status"
    let loadedModel: String?
    let modelVersion: String?
    let modelPath: String? = nil
    let precision: String? = nil
    let attention: String? = nil
    let customVocabularySupported: Bool = true
    let customVocabularyReady: Bool

    init(loadedModel: String?, modelVersion: String?) {
        self.loadedModel = loadedModel
        self.modelVersion = modelVersion
        customVocabularyReady = modelVersion == "v3" || modelVersion == "ultra" || ctcVocabularyReady()
    }
}

extension ParakeetSidecar {
    static func transcribeTdt(
        _ url: URL, version: SupportedModelVersion, language: Language?,
        vocabulary: [IncomingVocabularyTerm], lowSpeechProbability: Bool
    ) async throws -> (String, [Segment], Float) {
        guard let manager = asrManager else { throw ASRError.notInitialized }
        var state = TdtDecoderState.make(decoderLayers: await manager.decoderLayerCount)
        let terms = version == .v2 ? [] : vocabulary.map {
            CustomVocabularyTerm(text: $0.text, aliases: $0.aliases)
        }
        let result = try await withLibraryStdoutRedirected {
            // The manager survives the take. Clear its trie before any other
            // request (including live preview) can use it, even on failure.
            await manager.setCustomVocabulary(terms)
            do {
                #if VOICETYPR_TDT_GUARD
                let decoded = try await AsrManager.$skipBlankRecovery.withValue(lowSpeechProbability) {
                    try await manager.transcribe(url, decoderState: &state, language: language)
                }
                #else
                // Standalone SwiftPM harnesses use the unmodified dependency.
                let decoded = try await manager.transcribe(url, decoderState: &state, language: language)
                #endif
                await manager.setCustomVocabulary([])
                return decoded
            } catch {
                await manager.setCustomVocabulary([])
                throw error
            }
        }
        // Only V2 lacks the top-K joint and still uses post-decode CTC.
        var text = result.text
        if version == .v2 {
            text = await rescoreTranscriptIfPossible(result: result, audioURL: url, customVocabulary: vocabulary)
        }
        let segments = text == result.text ? segmentsFromTokenTimings(result.tokenTimings) : []
        return (text, segments, Float(result.duration))
    }
}
