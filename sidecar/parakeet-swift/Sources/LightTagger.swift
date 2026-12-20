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
    private static var loadGeneration = 0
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
        loadGeneration += 1
        let generation = loadGeneration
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
            let entry = sweepCompiledCopies(in: compiledCacheRoots(), current: path)
            let created = (try? entry?.resourceValues(forKeys: [.creationDateKey]))?.creationDate
            let source = entry == nil ? "no cache entry" : (created ?? .distantPast) >= started ? "compiled" : "cache hit"
            await finishLoad(path, loaded, started: started, source: source, generation: generation)
        }
    }

    private static func finishLoad(_ path: String, _ loaded: Loaded?, started: Date, source: String, generation: Int) {
        LibraryStdout.end()
        guard generation == loadGeneration else { return }
        let elapsed = Int(Date().timeIntervalSince(started) * 1000)
        if let loaded {
            state = .loaded(path: path, model: loaded.model)
            log("light: model loaded in \(elapsed) ms (\(source))")
        } else {
            state = .failed(path: path)
            log("light: model did not load (\(elapsed) ms, \(source))")
        }
        scheduleUnload()
    }

    /// Delivery may replace the pinned files. Drop the resident model and
    /// invalidate any load still crossing back from its background thread.
    static func unload() {
        loadGeneration += 1
        idleUnload?.cancel()
        idleUnload = nil
        state = .idle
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

    /// Core ML compiles the tagger's CPU program, about the size of its
    /// weights, into this process's e5rt bundle cache under ~/Library/Caches
    /// and reuses it on the next load (macOS may purge it under disk
    /// pressure). The sweep keeps one entry for the tagger in use, the newest
    /// whose build record names it: `current`, or at launch, when the
    /// current path is not known yet, a tagger still on disk. Entries for
    /// other or removed tagger versions and older duplicates go; other
    /// models' entries are never touched. Folders it empties are removed
    /// only at launch, when no load can be writing. Returns the kept entry.
    @discardableResult
    nonisolated static func sweepCompiledCopies(in roots: [URL], current: String?) -> URL? {
        let files = FileManager.default
        let wanted = current.map(standardized)
        var kept: URL?
        for root in roots {
            let builds = (try? files.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)) ?? []
            var tagger: [(entry: URL, source: String, created: Date)] = []
            for build in builds {
                for entry in (try? files.contentsOfDirectory(at: build, includingPropertiesForKeys: nil)) ?? [] {
                    if let source = taggerSource(of: entry) {
                        let created = (try? entry.resourceValues(forKeys: [.creationDateKey]))?.creationDate ?? .distantPast
                        tagger.append((entry, source, created))
                    }
                }
            }
            let live = tagger.filter {
                if let wanted { return $0.source == wanted }
                return files.fileExists(atPath: $0.source + "/model.mil")
            }
            let keep = live.max { $0.created < $1.created }?.entry
            for candidate in tagger where candidate.entry != keep {
                try? files.removeItem(at: candidate.entry)
            }
            if current == nil {
                for build in builds {
                    rmdir(build.path)
                }
                rmdir(root.path)
                rmdir(root.deletingLastPathComponent().path)
            }
            kept = kept ?? keep
        }
        return kept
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

    private nonisolated static func standardized(_ path: String) -> String {
        URL(fileURLWithPath: path).resolvingSymlinksInPath().path
    }

    /// The tagger path an entry's build record (`<chip>.e5`) names as its
    /// input, or nil when it was built from another model.
    private nonisolated static func taggerSource(of entry: URL) -> String? {
        let marker = Data("/\(modelName)/model.mil".utf8)
        guard let walk = FileManager.default.enumerator(at: entry, includingPropertiesForKeys: nil) else {
            return nil
        }
        for case let file as URL in walk where file.pathExtension == "e5" {
            guard let record = try? Data(contentsOf: file, options: .mappedIfSafe),
                  let found = record.range(of: marker) else { continue }
            var start = found.lowerBound
            while start > record.startIndex, record[start - 1] >= 0x20 {
                start -= 1
            }
            let end = found.upperBound - "/model.mil".utf8.count
            let source = String(decoding: record[start..<end], as: UTF8.self)
            guard let slash = source.firstIndex(of: "/") else { continue }
            return standardized(String(source[slash...]))
        }
        return nil
    }

    /// `--light-cache-harness <weights>`: sweeps a fake cache, with no real
    /// model, holding tagger entries built from <weights> (current, older
    /// duplicate, removed version) and one from another model. Run by the
    /// app's tests with the name the app installs.
    nonisolated static func runCacheHarness(weights: String) -> Never {
        let files = FileManager.default
        let base = files.temporaryDirectory.appendingPathComponent("light-cache-harness-\(getpid())", isDirectory: true)
        let installed = base.appendingPathComponent("models/local-light/current/\(weights)", isDirectory: true)
        let removedVersion = base.appendingPathComponent("models/local-light/old/\(weights)", isDirectory: true).path
        try? files.createDirectory(at: installed, withIntermediateDirectories: true)
        files.createFile(atPath: installed.appendingPathComponent("model.mil").path, contents: Data())
        var age = 0.0
        func entry(_ root: URL, _ name: String, builtFrom model: String) -> URL {
            let entry = root.appendingPathComponent("26B131/\(name)", isDirectory: true)
            let chip = entry.appendingPathComponent("\(name).bundle/H16S.bundle", isDirectory: true)
            try? files.createDirectory(at: chip.appendingPathComponent("main/main_bnns"), withIntermediateDirectories: true)
            var record = Data("input-file-path".utf8) + Data([0, 0x5e, 0, 0, 0])
            record += Data("\(model)/model.mil".utf8) + Data([0])
            files.createFile(atPath: chip.appendingPathComponent("H16S.e5").path, contents: record)
            files.createFile(atPath: chip.appendingPathComponent("main/main_bnns/bnns_program.bnnsir").path, contents: Data(count: 4096))
            age += 60
            try? files.setAttributes([.creationDate: Date(timeIntervalSinceNow: -100_000 + age)], ofItemAtPath: entry.path)
            return entry
        }
        var failures = 0
        func check(_ name: String, _ passed: Bool) {
            if !passed {
                failures += 1
                log("light_cache_harness: \(name) failed")
            }
        }
        let root = base.appendingPathComponent("Caches/sidecar/com.apple.e5rt.e5bundlecache", isDirectory: true)
        let olderDuplicate = entry(root, "A", builtFrom: installed.path)
        let current = entry(root, "B", builtFrom: installed.path)
        let oldVersion = entry(root, "C", builtFrom: removedVersion)
        let speech = entry(root, "D", builtFrom: "/models/parakeet/Encoder.mlmodelc")
        let exists = { (url: URL) in files.fileExists(atPath: url.path) }
        check("loads_only_the_precompiled_tagger",
            loadsOnly(installed.path) && !loadsOnly(installed.deletingLastPathComponent().appendingPathComponent("tagger.mlpackage").path))
        check("after_a_load_one_current_tagger_entry_survives",
            sweepCompiledCopies(in: [root], current: installed.path)?.lastPathComponent == "B"
                && exists(current) && !exists(olderDuplicate) && !exists(oldVersion))
        check("never_touches_other_models_entries", exists(speech))
        let laterCopy = entry(root, "E", builtFrom: installed.path)
        let staleAgain = entry(root, "F", builtFrom: removedVersion)
        check("at_launch_the_newest_installed_tagger_entry_survives",
            sweepCompiledCopies(in: [root], current: nil)?.lastPathComponent == "E"
                && exists(laterCopy) && !exists(current) && !exists(staleAgain) && exists(speech))
        let staleOnly = base.appendingPathComponent("Caches/other/com.apple.e5rt.e5bundlecache", isDirectory: true)
        _ = entry(staleOnly, "G", builtFrom: removedVersion)
        check("launch_sweep_removes_the_folders_it_empties",
            sweepCompiledCopies(in: [staleOnly], current: nil) == nil
                && !files.fileExists(atPath: staleOnly.deletingLastPathComponent().path))
        check("cache_root_is_named_after_the_process",
            compiledCacheRoots().contains { $0.deletingLastPathComponent().lastPathComponent == ProcessInfo.processInfo.processName })
        try? files.removeItem(at: base)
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
