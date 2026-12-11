import CoreML
import Foundation

/// Local Light: the punctuation-and-case tagger as a Core ML ML Program.
/// The host tokenizes and renders; this side turns token ids into per-token
/// probabilities. The compiled model (.mlmodelc) is loaded on the first
/// request and dropped after the idle period the host names. Never logs ids
/// or output.
@MainActor
enum LightTagger {
    static let vocabulary = 256_000
    static let maxTokens = 256
    static let punctClasses = 7
    static let caseClasses = 4

    private static var model: MLModel?
    private static var loadedPath: String?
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

    enum Failure: Error {
        case load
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
        let idleSeconds = max(1, (command["idle_seconds"] as? NSNumber)?.intValue ?? 120)
        idleUnload?.cancel()
        defer { scheduleUnload(after: idleSeconds) }
        do {
            if model == nil || loadedPath != path {
                try await load(path)
            }
            guard let model else { throw Failure.load }
            let (punct, casing) = try await withLibraryStdoutRedirected {
                try predict(model, ids: ids)
            }
            ParakeetSidecar.sendResponse(
                ProbsResponse(tokens: ids.count, punctB64: base64(punct), caseB64: base64(casing)),
                encoder: encoder
            )
        } catch Failure.load {
            ParakeetSidecar.sendError("light_load_failed", message: "The Local Light model did not load", encoder: encoder)
        } catch {
            ParakeetSidecar.sendError("light_failed", message: "The Local Light model did not run", encoder: encoder)
        }
    }

    private static func load(_ path: String) async throws {
        unload()
        let started = Date()
        do {
            let configuration = MLModelConfiguration()
            configuration.computeUnits = .cpuOnly
            model = try await withLibraryStdoutRedirected {
                try MLModel(contentsOf: URL(fileURLWithPath: path), configuration: configuration)
            }
            loadedPath = path
        } catch {
            unload()
            throw Failure.load
        }
        log("light: model loaded in \(Int(Date().timeIntervalSince(started) * 1000)) ms")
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

    private static func scheduleUnload(after seconds: Int) {
        idleUnload?.cancel()
        idleUnload = Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(seconds) * 1_000_000_000)
            guard !Task.isCancelled, model != nil else { return }
            unload()
            log("light: model unloaded after idle")
        }
    }

    static func unload() {
        model = nil
        loadedPath = nil
    }
}
