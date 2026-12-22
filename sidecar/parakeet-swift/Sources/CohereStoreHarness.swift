import CryptoKit
import FluidAudio
import Foundation

/// Filesystem-contract harness for the transactional Cohere model store. It
/// uses tiny stand-in files in a temporary root: the contract under test is
/// byte verification, staging cleanup and swap recovery, not speech accuracy.
enum CohereStoreHarness {
    private struct HarnessFailure: Error {
        let message: String
    }

    static func run() async {
        do {
            try await runChecks()
            fputs("cohere_store_harness: ok\n", stderr)
            exit(0)
        } catch let failure as HarnessFailure {
            fputs("cohere_store_harness: \(failure.message)\n", stderr)
            exit(1)
        } catch {
            fputs("cohere_store_harness: unexpected \(type(of: error))\n", stderr)
            exit(1)
        }
    }

    private static func runChecks() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("voicetypr-cohere-store-\(UUID().uuidString.lowercased())", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: root) }

        try ordinaryMismatchPreservesFiles(root: root)
        try await downloadFailurePreservesPreviousInstall(root: root)
        try await checksumFailurePreservesPreviousInstall(root: root)
        try await loadFailurePreservesPreviousInstall(root: root)
        try await cancellationPreservesPreviousInstall(root: root)
        try await successfulSwapPublishesStagedInstall(root: root)
        try interruptedSwapRecoveryRestoresBackup(root: root)
        try recoveryNeverDiscardsABackupBehindAnUnverifiedActiveTree(root: root)
        try recoveryRestoresValidOlderBackupAfterCorruptNewerBackup(root: root)
        try recoveryPreservesAllBackupsWhenNoneVerify(root: root)
        try rogueNewerBundleIsRejectedWithoutDeletion(root: root)
        try await stagedRogueBundleIsRejectedWithoutDeletion(root: root)
        try shippedPinsNameTheirExplicitDecoder()
        try dualManifestAcceptsLegacyGeneration(root: root)
        try deleteRemovesGenerationsAndArtifacts(root: root)
    }

    /// A non-forced load must report a mismatch without deleting the user's files.
    private static func ordinaryMismatchPreservesFiles(root: URL) throws {
        let generation = makeGeneration(label: "ordinary")
        let active = generation.current.directory(in: root)
        try writePayloads(corrupted(generation.currentPayloads), to: active)
        let corruptedFile = active.appendingPathComponent("encoder.mlmodelc/weights/weight.bin")
        let before = try Data(contentsOf: corruptedFile)

        let installed = CohereModelStore.installedPin(current: generation.current, legacy: nil, root: root)

        try require(installed == nil, "ordinary mismatch was accepted as installed")
        try require(FileManager.default.fileExists(atPath: corruptedFile.path), "ordinary mismatch deleted a file")
        try require((try Data(contentsOf: corruptedFile)) == before, "ordinary mismatch changed a file")
    }

    /// A failed staged download is rejected and the working legacy install is untouched.
    private static func downloadFailurePreservesPreviousInstall(root: URL) async throws {
        let generation = makeGeneration(label: "download-failure")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        let before = try readTree(active)

        do {
            let _: String = try await CohereModelStore.install(
                pin: generation.current,
                root: root,
                download: { staging, _ in
                    let partial = generation.currentPayloads.filter { key, _ in key == "vocab.json" }
                    try writePayloads(partial, to: staging)
                    throw HarnessFailure(message: "simulated network failure")
                },
                load: { _ in
                    throw HarnessFailure(message: "failed download reached the load stage")
                },
                willLoad: {},
                progress: { _ in }
            )
            throw HarnessFailure(message: "download failure install unexpectedly succeeded")
        } catch let failure as HarnessFailure {
            try require(failure.message == "simulated network failure", "download failure was swallowed")
        }

        try require((try readTree(active)) == before, "download failure changed the previous install")
        try require(transactionArtifacts(active).isEmpty, "download failure left transaction artifacts")
    }

    /// A corrupt staged download is rejected and the working legacy install is untouched.
    private static func checksumFailurePreservesPreviousInstall(root: URL) async throws {
        let generation = makeGeneration(label: "checksum")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        let before = try readTree(active)

        do {
            let _: String = try await CohereModelStore.install(
                pin: generation.current,
                root: root,
                download: { staging, _ in
                    try writePayloads(corrupted(generation.currentPayloads), to: staging)
                },
                load: { _ in
                    throw HarnessFailure(message: "checksum mismatch reached the load stage")
                },
                willLoad: {},
                progress: { _ in }
            )
            throw HarnessFailure(message: "checksum mismatch install unexpectedly succeeded")
        } catch CohereStoreError.checksumMismatch {
            // Expected rejection.
        }

        try require((try readTree(active)) == before, "checksum failure changed the previous install")
        try require(transactionArtifacts(active).isEmpty, "checksum failure left transaction artifacts")
    }

    /// A Core ML load/compile rejection of the verified staging tree still
    /// leaves the working install untouched and removes only staging.
    private static func loadFailurePreservesPreviousInstall(root: URL) async throws {
        let generation = makeGeneration(label: "load-failure")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        let before = try readTree(active)

        do {
            let _: String = try await CohereModelStore.install(
                pin: generation.current,
                root: root,
                download: { staging, _ in
                    try writePayloads(generation.currentPayloads, to: staging)
                },
                load: { _ in
                    throw HarnessFailure(message: "simulated Core ML load failure")
                },
                willLoad: {},
                progress: { _ in }
            )
            throw HarnessFailure(message: "load failure install unexpectedly succeeded")
        } catch let failure as HarnessFailure {
            try require(failure.message == "simulated Core ML load failure", "load failure was swallowed")
        }

        try require((try readTree(active)) == before, "load failure changed the previous install")
        try require(transactionArtifacts(active).isEmpty, "load failure left transaction artifacts")
    }

    /// Cancellation during the staged download must not destroy the working install.
    private static func cancellationPreservesPreviousInstall(root: URL) async throws {
        let generation = makeGeneration(label: "cancelled")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        let before = try readTree(active)

        do {
            let _: String = try await CohereModelStore.install(
                pin: generation.current,
                root: root,
                download: { staging, _ in
                    let partial = generation.currentPayloads.filter { key, _ in key == "vocab.json" }
                    try writePayloads(partial, to: staging)
                    throw CancellationError()
                },
                load: { _ in
                    throw HarnessFailure(message: "cancelled download reached the load stage")
                },
                willLoad: {},
                progress: { _ in }
            )
            throw HarnessFailure(message: "cancelled install unexpectedly succeeded")
        } catch CohereStoreError.cancelled {
            // Expected cancellation.
        }

        try require((try readTree(active)) == before, "cancellation changed the previous install")
        try require(transactionArtifacts(active).isEmpty, "cancellation left transaction artifacts")
    }

    /// Only a verified and load-tested staging tree replaces the active tree.
    private static func successfulSwapPublishesStagedInstall(root: URL) async throws {
        let generation = makeGeneration(label: "success")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        let legacyTree = try readTree(active)
        var loadSawLegacyActive = false
        var loadSawCurrentStaging = false

        let loaded: String = try await CohereModelStore.install(
            pin: generation.current,
            root: root,
            download: { staging, progress in
                try require(
                    staging.lastPathComponent == generation.current.subdirectory,
                    "staging did not use the remote precision leaf"
                )
                try require(
                    staging.deletingLastPathComponent().lastPathComponent
                        .hasPrefix("\(active.lastPathComponent).staging-"),
                    "staging was not isolated in a sibling transaction directory"
                )
                try writePayloads(generation.currentPayloads, to: staging)
                progress(generation.current.totalBytes, generation.current.totalBytes)
            },
            load: { staging in
                loadSawLegacyActive = (try? readTree(active)) == legacyTree
                loadSawCurrentStaging = ((try? readTree(staging)).map { treeContains($0, generation.currentPayloads) }) == true
                return "loaded"
            },
            willLoad: {},
            progress: { _ in }
        )

        try require(loaded == "loaded", "successful install returned the wrong value")
        try require(loadSawLegacyActive, "active install changed before the staged load finished")
        try require(loadSawCurrentStaging, "staged load did not see the verified files")
        try require(treeContains(try readTree(active), generation.currentPayloads), "successful swap did not publish staging")
        let marker = try? String(contentsOf: active.appendingPathComponent(CohereModelStore.revisionMarkerFile), encoding: .utf8)
        try require(marker == generation.current.revision, "successful swap did not write the revision marker")
        try require(transactionArtifacts(active).isEmpty, "successful swap left transaction artifacts")
    }

    /// A kill between moving the active tree aside and moving staging into place
    /// is recovered by moving the backup back.
    private static func interruptedSwapRecoveryRestoresBackup(root: URL) throws {
        let generation = makeGeneration(label: "recovery")
        let active = generation.current.directory(in: root)
        let backup = active.deletingLastPathComponent()
            .appendingPathComponent("\(active.lastPathComponent).old-interrupted", isDirectory: true)
        try writePayloads(generation.currentPayloads, to: backup)
        try require(!FileManager.default.fileExists(atPath: active.path), "recovery test unexpectedly had an active tree")

        CohereModelStore.recoverTransactions(for: generation.current, root: root)

        try require((try readTree(active)) == generation.currentPayloads, "interrupted swap was not restored")
        try require(!FileManager.default.fileExists(atPath: backup.path), "restored backup was not swept")
    }


    /// Backup sweep is only safe behind an active tree that itself verifies;
    /// otherwise the backup may be the last working copy and must survive.
    private static func recoveryNeverDiscardsABackupBehindAnUnverifiedActiveTree(root: URL) throws {
        let generation = makeGeneration(label: "backup-preservation")
        let active = generation.current.directory(in: root)
        let backup = active.deletingLastPathComponent()
            .appendingPathComponent("\(active.lastPathComponent).old-preserved", isDirectory: true)
        try writePayloads(corrupted(generation.currentPayloads), to: active)
        try writePayloads(generation.legacyPayloads, to: backup)
        let activeBefore = try readTree(active)

        CohereModelStore.recoverTransactions(for: generation.current, root: root)

        try require(FileManager.default.fileExists(atPath: backup.path), "recovery deleted a backup behind an unverified active tree")
        try require((try readTree(active)) == activeBefore, "recovery changed the unverified active tree")

        try FileManager.default.removeItem(at: active)
        try writePayloads(generation.currentPayloads, to: active)
        CohereModelStore.recoverTransactions(for: generation.current, root: root)
        try require(!FileManager.default.fileExists(atPath: backup.path), "recovery kept backup debris behind a verified active tree")
    }

    /// A corrupt newer backup must not displace a valid older backup. Recovery
    /// skips the corrupt candidate, restores the verified older candidate, and
    /// only then sweeps the corrupt leftover.
    private static func recoveryRestoresValidOlderBackupAfterCorruptNewerBackup(root: URL) throws {
        let generation = makeGeneration(label: "verified-backup-order")
        let active = generation.current.directory(in: root)
        let parent = active.deletingLastPathComponent()
        let corruptNewer = parent.appendingPathComponent("\(active.lastPathComponent).old-corrupt-newer", isDirectory: true)
        let validOlder = parent.appendingPathComponent("\(active.lastPathComponent).old-valid-older", isDirectory: true)
        try writePayloads(corrupted(generation.currentPayloads), to: corruptNewer)
        try writePayloads(generation.legacyPayloads, to: validOlder)
        try FileManager.default.setAttributes(
            [.modificationDate: Date()],
            ofItemAtPath: corruptNewer.path
        )
        try FileManager.default.setAttributes(
            [.modificationDate: Date(timeIntervalSinceNow: -60)],
            ofItemAtPath: validOlder.path
        )

        CohereModelStore.recoverTransactions(for: generation.current, legacy: generation.legacy, root: root)

        try require((try readTree(active)) == generation.legacyPayloads, "corrupt newer backup displaced the valid older backup")
        try require(!FileManager.default.fileExists(atPath: corruptNewer.path), "verified restore did not sweep the corrupt backup")
        try require(!FileManager.default.fileExists(atPath: validOlder.path), "restored backup was left behind as debris")
    }

    /// If no backup byte-verifies, recovery must fail closed and preserve every
    /// backup instead of deleting the user's last possible copies.
    private static func recoveryPreservesAllBackupsWhenNoneVerify(root: URL) throws {
        let generation = makeGeneration(label: "no-verified-backup")
        let active = generation.current.directory(in: root)
        let backup = active.deletingLastPathComponent()
            .appendingPathComponent("\(active.lastPathComponent).old-corrupt-only", isDirectory: true)
        try writePayloads(corrupted(generation.currentPayloads), to: backup)
        let before = try readTree(backup)

        CohereModelStore.recoverTransactions(for: generation.current, root: root)

        try require(!FileManager.default.fileExists(atPath: active.path), "recovery restored an unverified backup")
        try require((try readTree(backup)) == before, "recovery changed or deleted the only corrupt backup")
    }

    /// A verified legacy install plus a rogue newer encoder bundle is ambiguous:
    /// FluidAudio 0.18.8 probes that bundle, so load admission must reject the
    /// directory without deleting or changing any of the user's files.
    private static func rogueNewerBundleIsRejectedWithoutDeletion(root: URL) throws {
        let generation = makeGeneration(label: "rogue-bundle")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        try writePayloads(
            ["cohere_encoder_v3.mlmodelc/weights/weight.bin": Data("rogue-encoder".utf8)],
            to: active
        )
        let before = try readTree(active)

        let installed = CohereModelStore.installedPin(
            current: generation.current,
            legacy: generation.legacy,
            root: root
        )

        try require(installed == nil, "ambiguous rogue encoder bundle was admitted")
        try require(
            CohereModelStore.unexpectedTopLevelEntry(in: active, pin: generation.legacy) == "cohere_encoder_v3.mlmodelc",
            "rogue newer encoder bundle was not identified as ambiguous"
        )
        try require((try readTree(active)) == before, "ambiguous admission check changed files")
    }

    /// The same ambiguity check applies to freshly staged bytes before the
    /// publish step: a rogue extra bundle fails closed and never enters active.
    private static func stagedRogueBundleIsRejectedWithoutDeletion(root: URL) async throws {
        let generation = makeGeneration(label: "staged-rogue-bundle")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        let before = try readTree(active)

        do {
            let _: String = try await CohereModelStore.install(
                pin: generation.current,
                root: root,
                download: { staging, _ in
                    try writePayloads(generation.currentPayloads, to: staging)
                    try writePayloads(
                        ["cohere_encoder_v3.mlmodelc/weights/weight.bin": Data("rogue-encoder".utf8)],
                        to: staging
                    )
                },
                load: { _ in
                    throw HarnessFailure(message: "ambiguous staging tree reached the load stage")
                },
                willLoad: {},
                progress: { _ in }
            )
            throw HarnessFailure(message: "ambiguous staging tree unexpectedly installed")
        } catch CohereStoreError.ambiguousFiles {
            // Expected fail-closed rejection.
        }

        try require((try readTree(active)) == before, "ambiguous staged install changed the previous install")
        try require(transactionArtifacts(active).isEmpty, "ambiguous staged install left transaction artifacts")
    }

    /// The explicit decoder passed to FluidAudio must be the decoder bundle
    /// whose bytes the same pin verifies; otherwise the loader and manifest
    /// can drift apart on the next pin flip.
    private static func shippedPinsNameTheirExplicitDecoder() throws {
        for pin in [CohereModelPins.nanoQ8, CohereModelPins.nanoF16, CohereModelPins.fullF16] {
            let pinnedDecoder = pin.decoderVariant.compiledFileName + "/"
            try require(
                pin.files.keys.contains { $0.hasPrefix(pinnedDecoder) },
                "explicit decoder variant is not present in its pinned manifest"
            )
        }
    }

    /// Either generation is a complete offline install; the older one is reported as legacy.
    private static func dualManifestAcceptsLegacyGeneration(root: URL) throws {
        let generation = makeGeneration(label: "dual")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)

        let installed = CohereModelStore.installedPin(
            current: generation.current,
            legacy: generation.legacy,
            root: root
        )

        try require(installed?.isLegacy == true, "legacy manifest was not accepted as installed")
        try require(installed?.pin.revision == generation.legacy.revision, "legacy install resolved the wrong revision")
    }

    /// Explicit deletion removes both generation locations and all swap debris.
    private static func deleteRemovesGenerationsAndArtifacts(root: URL) throws {
        let generation = makeGeneration(label: "delete")
        let legacyElsewhere = CohereModelPin(
            revision: generation.legacy.revision,
            repo: generation.legacy.repo,
            folder: "harness/delete-legacy/model",
            subdirectory: generation.legacy.subdirectory,
            decoderVariant: generation.legacy.decoderVariant,
            files: generation.legacy.files
        )
        let active = generation.current.directory(in: root)
        let legacyDirectory = legacyElsewhere.directory(in: root)
        try writePayloads(generation.currentPayloads, to: active)
        try writePayloads(generation.legacyPayloads, to: legacyDirectory)
        let parent = active.deletingLastPathComponent()
        let staging = parent.appendingPathComponent("\(active.lastPathComponent).staging-delete", isDirectory: true)
        let backup = parent.appendingPathComponent("\(active.lastPathComponent).old-delete", isDirectory: true)
        try writePayloads(generation.currentPayloads, to: staging)
        try writePayloads(generation.legacyPayloads, to: backup)

        CohereModelStore.delete(current: generation.current, legacy: legacyElsewhere, root: root)

        try require(!FileManager.default.fileExists(atPath: active.path), "delete left the active generation")
        try require(!FileManager.default.fileExists(atPath: legacyDirectory.path), "delete left the legacy generation")
        try require(!FileManager.default.fileExists(atPath: staging.path), "delete left a staging directory")
        try require(!FileManager.default.fileExists(atPath: backup.path), "delete left a backup directory")
    }

    private struct Generation {
        let current: CohereModelPin
        let legacy: CohereModelPin
        let currentPayloads: [String: Data]
        let legacyPayloads: [String: Data]
    }

    private static func makeGeneration(label: String) -> Generation {
        let currentPayloads = payloads(contents: "current-\(label)")
        let legacyPayloads = payloads(contents: "legacy-\(label)")
        let folder = "harness/\(label)/model"
        return Generation(
            current: pin(revision: "current-\(label)", folder: folder, payloads: currentPayloads),
            legacy: pin(revision: "legacy-\(label)", folder: folder, payloads: legacyPayloads),
            currentPayloads: currentPayloads,
            legacyPayloads: legacyPayloads
        )
    }

    private static func payloads(contents: String) -> [String: Data] {
        [
            "encoder.mlmodelc/weights/weight.bin": Data("\(contents)-weights".utf8),
            "vocab.json": Data("\(contents)-vocab".utf8),
        ]
    }

    private static func pin(revision: String, folder: String, payloads: [String: Data]) -> CohereModelPin {
        let files = payloads.mapValues { data in
            CoherePinnedFile(
                size: UInt64(data.count),
                sha256: SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
            )
        }
        return CohereModelPin(
            revision: revision,
            repo: .cohereTranscribe2NanoCoreml,
            folder: folder,
            subdirectory: "q8",
            decoderVariant: .v3,
            files: files
        )
    }

    private static func writePayloads(_ payloads: [String: Data], to directory: URL) throws {
        for (path, data) in payloads {
            let file = directory.appendingPathComponent(path)
            try FileManager.default.createDirectory(
                at: file.deletingLastPathComponent(),
                withIntermediateDirectories: true
            )
            try data.write(to: file)
        }
    }

    private static func readTree(_ directory: URL) throws -> [String: Data] {
        guard let enumerator = FileManager.default.enumerator(at: directory, includingPropertiesForKeys: nil) else {
            return [:]
        }
        var tree: [String: Data] = [:]
        let prefix = directory.resolvingSymlinksInPath().path + "/"
        while let enumerated = enumerator.nextObject() as? URL {
            guard !enumerated.hasDirectoryPath else { continue }
            let file = enumerated.resolvingSymlinksInPath()
            let path = String(file.path.dropFirst(prefix.count))
            tree[path] = try Data(contentsOf: file)
        }
        return tree
    }


    private static func treeContains(_ tree: [String: Data], _ expected: [String: Data]) -> Bool {
        expected.allSatisfy { path, data in tree[path] == data }
    }

    private static func corrupted(_ payloads: [String: Data]) -> [String: Data] {
        payloads.mapValues { data in
            var corrupted = data
            corrupted.append(0)
            return corrupted
        }
    }

    private static func transactionArtifacts(_ active: URL) -> [String] {
        let parent = active.deletingLastPathComponent()
        let leaf = active.lastPathComponent
        guard let entries = try? FileManager.default.contentsOfDirectory(atPath: parent.path) else { return [] }
        return entries.filter { $0.hasPrefix("\(leaf).staging-") || $0.hasPrefix("\(leaf).old-") }
    }

    private static func require(_ condition: @autoclosure () throws -> Bool, _ message: String) throws {
        guard try condition() else { throw HarnessFailure(message: message) }
    }
}
