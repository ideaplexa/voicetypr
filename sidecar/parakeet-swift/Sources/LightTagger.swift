import CoreML
import Foundation

/// Local Light: the punctuation-and-case tagger as a Core ML ML Program.
/// The host tokenizes and renders; this side turns token ids into per-token
/// probabilities. A request that finds the compiled model (.mlmodelc) not
/// loaded starts the load off the command loop and replies "warming", so
/// Light never holds the sidecar across a load. The model is dropped after
/// the idle period the host names. Never logs ids or output.
@MainActor
enum LightTagger {
    static let vocabulary = 256_000
    static let maxTokens = 256
    static let punctClasses = 7
    static let caseClasses = 4

    private enum State {
        case idle
        case loading(path: String)
        case loaded(path: String, model: MLModel)
        case failed(path: String)
    }

    /// Carries the loaded model from the loading thread to the main actor;
    /// Core ML models may be used from any thread.
    private final class Loaded: @unchecked Sendable {
        let model: MLModel
        init(_ model: MLModel) { self.model = model }
    }

    private static var state = State.idle
    private static var idleSeconds = 120
    private static var idleUnload: Task<Void, Never>?

    struct ProbsResponse: Encodable {
        let type = "light_probs"
        let tokens: Int
        let punctB64: String
        let caseB64: String

        enum CodingKeys: String, CodingKey {
            case type, tokens
            case punctB64 = "punct_b64"
            case caseB64 = "case_b64"
        }
    }

    struct WarmingResponse: Encodable {
        let type = "light_warming"
    }

    enum Failure: Error {
        case predict
    }

    static func handle(_ command: [String: Any], encoder: JSONEncoder) async {
        guard let path = command["model_path"] as? String,
              let raw = command["input_ids"] as? [NSNumber],
              (2...maxTokens).contains(raw.count) else {
            ParakeetSidecar.sendError("light_invalid", message: "model_path and 2 to 256 input_ids are required", encoder: encoder)
            return
        }
        let ids = raw.map(\.intValue)
        guard ids.allSatisfy({ (0..<vocabulary).contains($0) }) else {
            ParakeetSidecar.sendError("light_invalid", message: "input_ids out of range", encoder: encoder)
            return
        }
        idleSeconds = max(1, (command["idle_seconds"] as? NSNumber)?.intValue ?? 120)
        scheduleUnload()
        switch state {
        case .loaded(let loadedPath, let model) where loadedPath == path:
            do {
                let (punct, casing) = try await withLibraryStdoutRedirected {
                    try predict(model, ids: ids)
                }
                ParakeetSidecar.sendResponse(
                    ProbsResponse(tokens: ids.count, punctB64: base64(punct), caseB64: base64(casing)),
                    encoder: encoder
                )
            } catch {
                ParakeetSidecar.sendError("light_failed", message: "The Local Light model did not run", encoder: encoder)
            }
        case .failed(let failedPath) where failedPath == path:
            ParakeetSidecar.sendError("light_load_failed", message: "The Local Light model did not load", encoder: encoder)
        case .loading:
            ParakeetSidecar.sendResponse(WarmingResponse(), encoder: encoder)
        default:
            startLoad(path)
            ParakeetSidecar.sendResponse(WarmingResponse(), encoder: encoder)
        }
    }

    /// One load at a time, on a background thread, with stdout redirected
    /// until it ends. It writes nothing to the protocol; the next request
    /// sees its result.
    private static func startLoad(_ path: String) {
        state = .loading(path: path)
        LibraryStdout.begin()
        let started = Date()
        Task.detached(priority: .userInitiated) {
            let loaded: Loaded?
            do {
                let configuration = MLModelConfiguration()
                configuration.computeUnits = .cpuOnly
                loaded = Loaded(try MLModel(contentsOf: URL(fileURLWithPath: path), configuration: configuration))
            } catch {
                loaded = nil
            }
            await finishLoad(path, loaded, started: started)
        }
    }

    private static func finishLoad(_ path: String, _ loaded: Loaded?, started: Date) {
        LibraryStdout.end()
        if let loaded {
            state = .loaded(path: path, model: loaded.model)
            log("light: model loaded in \(Int(Date().timeIntervalSince(started) * 1000)) ms")
        } else {
            state = .failed(path: path)
            log("light: model did not load")
        }
        scheduleUnload()
    }

    private static func predict(_ model: MLModel, ids: [Int]) throws -> ([Float], [Float]) {
        let tokens = ids.count
        let input = try MLMultiArray(shape: [1, NSNumber(value: tokens)], dataType: .int32)
        for (index, id) in ids.enumerated() {
            input[[0, NSNumber(value: index)]] = NSNumber(value: Int32(id))
        }
        let features = try MLDictionaryFeatureProvider(dictionary: ["input_ids": MLFeatureValue(multiArray: input)])
        let output = try model.prediction(from: features)
        guard let punct = output.featureValue(for: "punct_probs")?.multiArrayValue,
              let casing = output.featureValue(for: "case_probs")?.multiArrayValue else {
            throw Failure.predict
        }
        return (try rows(punct, tokens: tokens, classes: punctClasses), try rows(casing, tokens: tokens, classes: caseClasses))
    }

    /// Row-major `[tokens, classes]` from a `[1, tokens, classes]` output, whatever its strides or float type.
    private static func rows(_ array: MLMultiArray, tokens: Int, classes: Int) throws -> [Float] {
        guard array.shape.map(\.intValue) == [1, tokens, classes] else {
            throw Failure.predict
        }
        var values = [Float](repeating: 0, count: tokens * classes)
        for token in 0..<tokens {
            for label in 0..<classes {
                values[token * classes + label] = array[[0, NSNumber(value: token), NSNumber(value: label)]].floatValue
            }
        }
        guard values.allSatisfy(\.isFinite) else {
            throw Failure.predict
        }
        return values
    }

    private static func base64(_ values: [Float]) -> String {
        var data = Data(capacity: values.count * 4)
        for value in values {
            withUnsafeBytes(of: value.bitPattern.littleEndian) { data.append(contentsOf: $0) }
        }
        return data.base64EncodedString()
    }

    /// Drops a loaded model after the idle period; never touches a load in
    /// progress (its end schedules this again).
    private static func scheduleUnload() {
        idleUnload?.cancel()
        let seconds = idleSeconds
        idleUnload = Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(seconds) * 1_000_000_000)
            guard !Task.isCancelled, case .loaded = state else { return }
            state = .idle
            log("light: model unloaded after idle")
        }
    }
}
