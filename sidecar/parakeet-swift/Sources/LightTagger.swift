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
    nonisolated static let modelName = "tagger.mlmodelc"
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
              loadsOnly(path),
              let raw = command["input_ids"] as? [NSNumber],
              (2...maxTokens).contains(raw.count) else {
            ParakeetSidecar.sendError("light_invalid", message: "a \(modelName) model_path and 2 to 256 input_ids are required", encoder: encoder)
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
            purgeCompiledCopies(in: compiledCacheRoots(), removeEmptyFolders: false)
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

    /// Every load makes Core ML compile the tagger's CPU program, about the
    /// size of its weights, into this process's e5rt bundle cache under
    /// ~/Library/Caches, and Core ML keeps it there. A loaded model keeps its
    /// own mapping, so the copy is deleted as soon as a load ends, and at
    /// launch in case a load was cut short. Only entries whose build record
    /// names a tagger.mlmodelc are touched; other models' entries stay. Empty
    /// folders are removed only at launch, when no load can be writing.
    @discardableResult
    nonisolated static func purgeCompiledCopies(in roots: [URL], removeEmptyFolders: Bool) -> Int {
        let files = FileManager.default
        let marker = Data("/\(modelName)/model.mil".utf8)
        var removed = 0
        for root in roots {
            for build in (try? files.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)) ?? [] {
                for entry in (try? files.contentsOfDirectory(at: build, includingPropertiesForKeys: nil)) ?? []
                where builtFromTagger(entry, marker: marker) {
                    if (try? files.removeItem(at: entry)) != nil {
                        removed += 1
                    }
                }
                if removeEmptyFolders {
                    rmdir(build.path)
                }
            }
            if removeEmptyFolders {
                rmdir(root.path)
                rmdir(root.deletingLastPathComponent().path)
            }
        }
        return removed
    }

    /// Only the precompiled tagger loads; a source model (.mlpackage) would
    /// make Core ML compile a copy into the temp folder.
    nonisolated static func loadsOnly(_ path: String) -> Bool {
        URL(fileURLWithPath: path).lastPathComponent == modelName
    }

    /// Where Core ML keeps this process's compiled bundles: a folder named
    /// after the process (or its bundle) under the user's Caches.
    nonisolated static func compiledCacheRoots() -> [URL] {
        guard let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first else {
            return []
        }
        let owners = Set([ProcessInfo.processInfo.processName, Bundle.main.bundleIdentifier].compactMap { $0 })
        return owners.sorted().map {
            caches.appendingPathComponent($0, isDirectory: true)
                .appendingPathComponent("com.apple.e5rt.e5bundlecache", isDirectory: true)
        }
    }

    private nonisolated static func builtFromTagger(_ entry: URL, marker: Data) -> Bool {
        guard let walk = FileManager.default.enumerator(at: entry, includingPropertiesForKeys: nil) else {
            return false
        }
        for case let file as URL in walk where file.pathExtension == "e5" {
            if let record = try? Data(contentsOf: file, options: .mappedIfSafe), record.range(of: marker) != nil {
                return true
            }
        }
        return false
    }

    /// `--light-cache-harness <weights>`: purges a fake cache holding one
    /// entry built from <weights> and one built from another model, with no
    /// real model. Run by the app's tests with the name the app installs.
    nonisolated static func runCacheHarness(weights: String) -> Never {
        let files = FileManager.default
        let caches = files.temporaryDirectory.appendingPathComponent("light-cache-harness-\(getpid())", isDirectory: true)
        let root = caches.appendingPathComponent("com.apple.e5rt.e5bundlecache", isDirectory: true)
        func entry(_ name: String, builtFrom model: String) -> URL {
            let entry = root.appendingPathComponent("26B131/\(name)", isDirectory: true)
            let chip = entry.appendingPathComponent("\(name).bundle/H16S.bundle", isDirectory: true)
            try? files.createDirectory(at: chip.appendingPathComponent("main/main_bnns"), withIntermediateDirectories: true)
            files.createFile(
                atPath: chip.appendingPathComponent("H16S.e5").path,
                contents: Data("input-file-path\0/Users/u/Library/Application Support/x/\(model)/model.mil\0".utf8)
            )
            files.createFile(atPath: chip.appendingPathComponent("main/main_bnns/bnns_program.bnnsir").path, contents: Data(count: 4096))
            return entry
        }
        var failures = 0
        func check(_ name: String, _ passed: Bool) {
            if !passed {
                failures += 1
                log("light_cache_harness: \(name) failed")
            }
        }
        let tagger = entry("A", builtFrom: weights)
        let other = entry("B", builtFrom: "Encoder.mlmodelc")
        check("loads_only_the_precompiled_tagger",
            loadsOnly("/models/local-light/x/\(weights)") && !loadsOnly("/models/local-light/x/tagger.mlpackage"))
        check("after_load_removes_only_the_tagger_copy",
            purgeCompiledCopies(in: [root], removeEmptyFolders: false) == 1
                && !files.fileExists(atPath: tagger.path) && files.fileExists(atPath: other.path))
        try? files.removeItem(at: other)
        _ = entry("C", builtFrom: weights)
        check("launch_sweep_leaves_no_folder",
            purgeCompiledCopies(in: [root], removeEmptyFolders: true) == 1 && !files.fileExists(atPath: caches.path))
        check("cache_root_is_named_after_the_process",
            compiledCacheRoots().contains { $0.deletingLastPathComponent().lastPathComponent == ProcessInfo.processInfo.processName })
        try? files.removeItem(at: caches)
        log("light_cache_harness: \(failures == 0 ? "ok" : "\(failures) failure(s)")")
        exit(failures == 0 ? 0 : 1)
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
