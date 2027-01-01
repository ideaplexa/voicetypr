@preconcurrency import CoreML
import CryptoKit
import FluidAudio
import Foundation
import os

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

        try await streamingTransfer(root: root)
        try ordinaryMismatchPreservesFiles(root: root)
        try corruptCrossKvIsRejected(root: root)
        try await freshInstallPublishesNewGeneration(root: root)
        try await downloadFailurePreservesPreviousInstall(root: root)
        try await checksumFailurePreservesPreviousInstall(root: root)
        try await loadFailurePreservesPreviousInstall(root: root)
        try await concurrentRecoveryDuringWarmLoadPreservesRestoredModel(root: root)
        try await freshLoadFailure(root: root)
        try await cancellationPreservesPreviousInstall(root: root)
        try await successfulSwapPublishesStagedInstall(root: root)
        try interruptedSwapRecoveryRestoresBackup(root: root)
        try recoveryNeverDiscardsABackupBehindAnUnverifiedActiveTree(root: root)
        try recoveryRestoresValidOlderBackupAfterCorruptNewerBackup(root: root)
        try recoveryPreservesAllBackupsWhenNoneVerify(root: root)
        try rogueNewerBundleIsRejectedWithoutDeletion(root: root)
        try await stagedRogueBundleIsRejectedWithoutDeletion(root: root)
        try decodePolicy()
        try shippedPinsNameTheirExplicitDecoder()
        try shippedNanoPinsMatchTheHotfixManifest()
        try shippedFull8bitPinMatchesManifest()
        try dualManifestAcceptsLegacyGeneration(root: root)
        try deleteRemovesGenerationsAndArtifacts(root: root)
    }

    private static func decodePolicy() throws {
        let window = 35 * 16_000
        let threshold: UInt64 = 16 * 1024 * 1024 * 1024
        for (samples, memory, expected) in [
            (window, threshold, 1), (window + 1, threshold - 1, 1),
            (window + 1, threshold, 2), (window * 3, threshold / 2, 1),
            (window * 3, threshold * 2, 2),
        ] {
            try require(
                CohereDecodePolicy.concurrency(samples: samples, physicalMemory: memory) == expected,
                "unexpected Cohere window concurrency"
            )
        }
        for model in CohereLocalModel.allCases {
            for (command, token) in [
                ([String: Bool](), CohereAsrConfig.SpecialTokens.verbatim),
                (["clean_mode": false], CohereAsrConfig.SpecialTokens.verbatim),
                (["clean_mode": true], CohereAsrConfig.SpecialTokens.clean),
            ] {
                let mode = CohereDecodePolicy.mode(for: command)
                let prompt = try model.fluidModel.promptSequence(language: .english, mode: mode)
                try require(prompt.contains(token), "wrong Cohere transcript mode")
            }
        }
        let response = TranscriptionResponse(text: "", cappedWindows: 2)
        let json = try JSONSerialization.jsonObject(with: JSONEncoder().encode(response)) as? [String: Any]
        try require(json?["capped_windows"] as? Int == 2, "capped window count missing")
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

    /// `cohere_cross_kv` is a required input of the v5 decoder generation. A
    /// byte-corrupt copy must fail closed instead of reaching Core ML.
    private static func corruptCrossKvIsRejected(root: URL) throws {
        let generation = makeGeneration(label: "crosskv-corrupt")
        var payloads = generation.currentPayloads
        let crossKv = "cohere_cross_kv.mlmodelc/weights/weight.bin"
        payloads[crossKv] = Data("crosskv-current".utf8)
        let current = pin(
            revision: "crosskv-current",
            folder: generation.current.folder,
            payloads: payloads
        )
        let active = current.directory(in: root)
        var corrupt = payloads
        corrupt[crossKv] = Data("crosskv-corrupt".utf8)
        try writePayloads(corrupt, to: active)
        let before = try readTree(active)

        let installed = CohereModelStore.installedPin(current: current, legacy: nil, root: root)

        try require(installed == nil, "corrupt cross-K/V was accepted as installed")
        try require(CohereModelStore.firstMismatch(in: active, pin: current) == crossKv, "corrupt cross-K/V was not identified")
        try require((try readTree(active)) == before, "corrupt cross-K/V check changed files")
    }

    /// A first-time install has no legacy tree to preserve; warm the verified
    /// tree at its final location. Exercise both shipped
    /// v5 decoder variants, since their cross-K/V input is load-bearing.
    private static func freshInstallPublishesNewGeneration(root: URL) async throws {
        let cases: [(String, CoherePipeline.DecoderVariant, String)] = [
            ("q8", .v5Int8, "cohere_decoder_cache_external_v5_int8.mlmodelc"),
            ("f16", .v5, "cohere_decoder_cache_external_v5.mlmodelc"),
        ]
        for (label, decoderVariant, decoderBundle) in cases {
            let currentPayloads = v5Payloads(contents: "fresh-current-\(label)", decoderBundle: decoderBundle)
            let legacyPayloads = payloads(contents: "fresh-legacy-\(label)")
            let folder = "harness/fresh-install-\(label)/model"
            let current = pin(
                revision: "fresh-current-\(label)",
                folder: folder,
                payloads: currentPayloads,
                decoderVariant: decoderVariant
            )
            let legacy = pin(
                revision: "fresh-legacy-\(label)",
                folder: folder,
                payloads: legacyPayloads
            )
            let active = current.directory(in: root)
            try require(!FileManager.default.fileExists(atPath: active.path), "fresh install unexpectedly had an active tree")
            try require(current.decoderVariant.compiledFileName == decoderBundle, "fresh install pin names the wrong v5 decoder")

            let loaded: String = try await CohereModelStore.install(
                pin: current,
                legacy: legacy,
                root: root,
                download: { staging, progress in
                    try writePayloads(currentPayloads, to: staging)
                    progress(current.totalBytes, current.totalBytes)
                },
                load: { directory in
                    try require(directory == active, "fresh load used the wrong path")
                    try require(treeContains(try readTree(directory), currentPayloads), "fresh load did not see verified files")
                    try require(current.decoderVariant.compiledFileName == decoderBundle, "fresh load dropped the explicit v5 decoder")
                    return "loaded-fresh-\(label)"
                },
                willLoad: {},
                progress: { _ in }
            )

            try require(loaded == "loaded-fresh-\(label)", "fresh install returned the wrong value")
            try require(treeContains(try readTree(active), currentPayloads), "fresh install did not publish staging")
            let installed = CohereModelStore.installedPin(current: current, legacy: legacy, root: root)
            try require(installed?.isLegacy == false, "fresh install resolved as legacy")
            try require(installed?.pin.revision == current.revision, "fresh install resolved the wrong revision")
            try require(installed?.pin.decoderVariant.compiledFileName == decoderBundle, "fresh install resolved the wrong decoder variant")
        }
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

    /// Core ML rejection at the final path restores the previous tree.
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

    private static func freshLoadFailure(root: URL) async throws {
        let generation = makeGeneration(label: "fresh-rejection")
        let active = generation.current.directory(in: root)
        do {
            let _: Void = try await CohereModelStore.install(
                pin: generation.current, root: root,
                download: { staging, _ in try writePayloads(generation.currentPayloads, to: staging) },
                load: { directory in
                    try require(directory == active, "failed load used a staging path")
                    throw CohereStoreError.installFailed
                },
                willLoad: {}, progress: { _ in }
            )
            throw HarnessFailure(message: "fresh load rejection was swallowed")
        } catch CohereStoreError.installFailed {}
        try require(!FileManager.default.fileExists(atPath: active.path), "failed first install remained active")
        try require(transactionArtifacts(active).isEmpty, "failed first load left artifacts")
    }

    /// If another process runs transaction recovery during the final-path warm
    /// load and restores the previous working install, `publish`'s rollback must
    /// not delete that restored active directory.
    private static func concurrentRecoveryDuringWarmLoadPreservesRestoredModel(root: URL) async throws {
        let generation = makeGeneration(label: "concurrent-recovery")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        let before = try readTree(active)

        do {
            let _: String = try await CohereModelStore.install(
                pin: generation.current,
                root: root,
                download: { staging, progress in
                    try writePayloads(generation.currentPayloads, to: staging)
                    progress(generation.current.totalBytes, generation.current.totalBytes)
                },
                load: { _ in
                    CohereModelStore.recoverTransactions(
                        for: generation.current,
                        legacy: generation.legacy,
                        root: root
                    )
                    return "loaded-after-recovery"
                },
                willLoad: {},
                progress: { _ in }
            )
            throw HarnessFailure(message: "install succeeded after concurrent recovery")
        } catch CohereStoreError.installFailed {
            // Expected: marker was removed by the concurrent recovery.
        }

        try require(FileManager.default.fileExists(atPath: active.path), "rollback deleted the restored working model")
        try require((try readTree(active)) == before, "rollback altered the restored working model")
        try require(transactionArtifacts(active).isEmpty, "concurrent recovery left transaction artifacts")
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

    /// The new tree stays unavailable during the one final-path load.
    private static func successfulSwapPublishesStagedInstall(root: URL) async throws {
        let generation = makeGeneration(label: "success")
        let active = generation.current.directory(in: root)
        try writePayloads(generation.legacyPayloads, to: active)
        var loadCount = 0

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
            load: { directory in
                loadCount += 1
                try require(directory == active, "load used a staging path")
                try require(treeContains(try readTree(directory), generation.currentPayloads), "load saw stale bytes")
                try require(CohereModelStore.installedPin(current: generation.current, legacy: nil, root: root) == nil,
                            "unwarmed install was admitted")
                return "loaded"
            },
            willLoad: {},
            progress: { _ in }
        )

        try require(loaded == "loaded", "successful install returned the wrong value")
        try require(loadCount == 1, "expected exactly one final-path load")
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

        try FileManager.default.moveItem(at: active, to: backup)
        try writePayloads(generation.legacyPayloads, to: active)
        try "voicetypr-v1".write(to: active.appendingPathComponent(CohereModelStore.pendingLoad),
                                 atomically: true, encoding: .utf8)
        CohereModelStore.recoverTransactions(for: generation.current, legacy: generation.legacy, root: root)
        try require((try readTree(active)) == generation.currentPayloads, "interrupted final load was not rolled back")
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
        for pin in [
            CohereModelPins.nanoQ8,
            CohereModelPins.nanoF16,
            CohereModelPins.nanoQ8Legacy,
            CohereModelPins.nanoF16Legacy,
            CohereModelPins.full8bit,
            CohereModelPins.fullF16,
        ] {
            let pinnedDecoder = pin.decoderVariant.compiledFileName + "/"
            try require(
                pin.files.keys.contains { $0.hasPrefix(pinnedDecoder) },
                "explicit decoder variant is not present in its pinned manifest"
            )
        }
    }

    /// The hotfix moves both Nano precisions to the same immutable revision,
    /// with the v5 decoder, cross-K/V input and pre-staged alignment files.
    /// Legacy v3 stays complete for offline installs but is never the active pin.
    private static func shippedNanoPinsMatchTheHotfixManifest() throws {
        for pin in [CohereModelPins.nanoQ8, CohereModelPins.nanoF16] {
            try require(pin.revision == "e7abe35295a4d6e7cea3d8c81655f7223f10b31f", "active Nano pin revision drifted")
            try require(pin.files.count == 22, "active Nano pin file count drifted")
            try require(pin.files.keys.contains("alignment_tokenizer.json"), "active Nano pin lost the alignment tokenizer")
            try require(pin.files.keys.contains { $0.hasPrefix("cohere_alignment_head.mlmodelc/") }, "active Nano pin lost the alignment head")
            try require(pin.files.keys.contains { $0.hasPrefix("cohere_cross_kv.mlmodelc/") }, "active Nano pin lost cross-K/V")
        }
        try require(CohereModelPins.nanoQ8.totalBytes == 509_944_000, "Nano Q8 active size drifted")
        try require(CohereModelPins.nanoF16.totalBytes == 942_521_796, "Nano F16 active size drifted")
        try require(
            CohereModelPins.nanoQ8.decoderVariant.compiledFileName == "cohere_decoder_cache_external_v5_int8.mlmodelc",
            "Nano Q8 does not explicitly load the v5 INT8 decoder"
        )
        try require(
            CohereModelPins.nanoF16.decoderVariant.compiledFileName == "cohere_decoder_cache_external_v5.mlmodelc",
            "Nano F16 does not explicitly load the v5 decoder"
        )

        for pin in [CohereModelPins.nanoQ8Legacy, CohereModelPins.nanoF16Legacy] {
            try require(pin.revision == "e662d2c9cf781c4a6303f023d99999e8acfcbe87", "legacy Nano pin revision drifted")
            try require(pin.files.count == 11, "legacy Nano pin file count drifted")
            try require(
                pin.decoderVariant.compiledFileName == "cohere_decoder_cache_external_v3.mlmodelc",
                "legacy Nano pin does not explicitly load the v3 decoder"
            )
            try require(!pin.files.keys.contains { $0.hasPrefix("cohere_cross_kv.mlmodelc/") }, "legacy Nano pin gained cross-K/V")
        }
        try require(CohereModelPins.nanoQ8Legacy.totalBytes == 529_794_507, "Nano Q8 legacy size drifted")
        try require(CohereModelPins.nanoF16Legacy.totalBytes == 887_044_372, "Nano F16 legacy size drifted")
        try require(
            CohereLocalModel.nano8bit.pin.decoderVariant.compiledFileName == "cohere_decoder_cache_external_v5_int8.mlmodelc",
            "Nano Q8 model mapping lost the v5 INT8 decoder"
        )
        try require(
            CohereLocalModel.nanoFull.pin.decoderVariant.compiledFileName == "cohere_decoder_cache_external_v5.mlmodelc",
            "Nano F16 model mapping lost the v5 decoder"
        )
        for model in [CohereLocalModel.nano8bit, CohereLocalModel.nanoFull] {
            try require(
                model.legacyPin?.decoderVariant.compiledFileName == "cohere_decoder_cache_external_v3.mlmodelc",
                "\(model.rawValue) legacy mapping does not load the v3 decoder"
            )
        }
        try require(CohereModelPins.fullF16.revision == "3f6bb6d6f043ce1b3f642a1e879f3aea01ece01c", "Full 2.0 pin changed in the Nano hotfix")
        try require(CohereModelPins.fullF16.totalBytes == 4_255_175_806, "Full 2.0 size drifted")
        for pin in [
            CohereModelPins.nanoQ8,
            CohereModelPins.nanoF16,
            CohereModelPins.nanoQ8Legacy,
            CohereModelPins.nanoF16Legacy,
            CohereModelPins.fullF16,
        ] {
            try require(pin.encoderComputeUnits == nil, "existing Cohere pin gained unexpected encoder compute-unit override")
            try require(pin.decoderComputeUnits == nil, "existing Cohere pin gained unexpected decoder compute-unit override")
        }
    }

    /// Cohere Transcribe 2.0 8-bit pins the immutable ideaplexa q8 bundle,
    /// explicitly selects the INT8 v5 decoder, and locks compute units to ANE
    /// encoder + CPU decoder (never `.cpuAndGPU` or `.all`).
    private static func shippedFull8bitPinMatchesManifest() throws {
        let pin = CohereModelPins.full8bit
        try require(pin.repo == nil, "Full 8-bit must use arbitrary repoId rather than FluidAudio Repo enum")
        try require(pin.repoId == "ideaplexa/cohere-transcribe-2.0-coreml-voicetypr", "Full 8-bit repoId drifted")
        try require(pin.revision == "7e55105d7e9c73699685a53df293f0227340a111", "Full 8-bit revision drifted")
        try require(pin.folder == "cohere-transcribe-2.0/q8", "Full 8-bit folder drifted")
        try require(pin.subdirectory == "q8", "Full 8-bit subdirectory drifted")
        try require(pin.files.count == 22, "Full 8-bit file count drifted")
        try require(pin.totalBytes == 2_262_420_058, "Full 8-bit totalBytes drifted")
        try require(pin.decoderVariant == .v5Int8, "Full 8-bit must explicitly select v5Int8 decoder")
        try require(
            pin.decoderVariant.compiledFileName == "cohere_decoder_cache_external_v5_int8.mlmodelc",
            "Full 8-bit decoder bundle name drifted"
        )
        try require(
            pin.encoderComputeUnits == .cpuAndNeuralEngine,
            "Full 8-bit encoder compute units must be cpuAndNeuralEngine"
        )
        try require(
            pin.decoderComputeUnits == .cpuOnly,
            "Full 8-bit decoder compute units must be cpuOnly"
        )
        try require(CohereLocalModel.full8bit.modelIdentifier == "cohere-transcribe-2-8bit", "Full 8-bit modelIdentifier drifted")
        try require(CohereLocalModel.full8bit.rawValue == "cohere_2_8bit", "Full 8-bit wireVersion drifted")
        try require(CohereLocalModel.full8bit.fluidModel == .transcribe2, "Full 8-bit fluidModel must be .transcribe2")
        try require(CohereLocalModel.full8bit.legacyPin == nil, "Full 8-bit should have no legacy pin")
        try require(!SupportedModel.cohere(.full8bit).supportsStreamEngine("cohere_preview"), "Full 8-bit must not support cohere_preview")
        let resolved = try CohereModelStore.resolveURL(for: pin, relativePath: "vocab.json")
        try require(
            resolved.absoluteString.hasSuffix("/ideaplexa/cohere-transcribe-2.0-coreml-voicetypr/resolve/7e55105d7e9c73699685a53df293f0227340a111/q8/vocab.json"),
            "Full 8-bit resolve URL drifted: \(resolved.absoluteString)"
        )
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
            repoId: generation.legacy.repoId,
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

    private static func v5Payloads(contents: String, decoderBundle: String) -> [String: Data] {
        [
            "cohere_encoder_v3.mlmodelc/weights/weight.bin": Data("\(contents)-encoder".utf8),
            "\(decoderBundle)/weights/weight.bin": Data("\(contents)-decoder".utf8),
            "cohere_cross_kv.mlmodelc/weights/weight.bin": Data("\(contents)-crosskv".utf8),
            "cohere_alignment_head.mlmodelc/weights/weight.bin": Data("\(contents)-alignment".utf8),
            "alignment_tokenizer.json": Data("\(contents)-alignment-tokenizer".utf8),
            "vocab.json": Data("\(contents)-vocab".utf8),
        ]
    }

    private static func pin(
        revision: String,
        folder: String,
        payloads: [String: Data],
        decoderVariant: CoherePipeline.DecoderVariant = .v3
    ) -> CohereModelPin {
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
            decoderVariant: decoderVariant,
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

extension CohereStoreHarness {
    /// Real URLSession delegate callbacks with deterministic HTTP responses.
    private final class FixtureProtocol: URLProtocol, @unchecked Sendable {
        struct Reply: Sendable {
            let code: Int
            let body: String
            var headers: [String: String] = [:]
            var stall = false
            var drop = false
        }

        static let script = OSAllocatedUnfairLock(initialState: [Reply]())
        static let ranges = OSAllocatedUnfairLock(initialState: [String]())

        override class func canInit(with request: URLRequest) -> Bool { true }
        override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
        override func stopLoading() {}
        override func startLoading() {
            Self.ranges.withLock { $0.append(request.value(forHTTPHeaderField: "Range") ?? "-") }
            guard let reply = Self.script.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) else {
                client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
                return
            }
            if reply.drop {
                client?.urlProtocol(self, didFailWithError: URLError(.networkConnectionLost))
                return
            }
            var headers = reply.headers
            headers["Content-Type"] = "application/octet-stream"
            guard let url = request.url,
                  let response = HTTPURLResponse(url: url, statusCode: reply.code,
                                                httpVersion: "HTTP/1.1", headerFields: headers)
            else {
                client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
                return
            }
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            if !reply.body.isEmpty { client?.urlProtocol(self, didLoad: Data(reply.body.utf8)) }
            if !reply.stall {
                client?.urlProtocolDidFinishLoading(self)
            }
        }
    }

    private static func streamingTransfer(root: URL) async throws {
        let manager = FileManager.default
        let prefix = String(repeating: "a", count: 128 * 1024)
        let payload = Data((prefix + "def").utf8)
        let model = pin(revision: "fixture", folder: "fixture/q8", payloads: ["weight.bin": payload])
        let staging = root.appendingPathComponent("fixture/q8.staging-transfer/q8")
        let destination = staging.appendingPathComponent("weight.bin")
        let partial = destination.appendingPathExtension("partial")
        let url = URL(string: "https://fixture.invalid/weight.bin")!
        let pinned = model.files["weight.bin"]!
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [FixtureProtocol.self]
        configuration.timeoutIntervalForRequest = 5
        func temporaryDownloads() throws -> Set<String> {
            Set(try manager.contentsOfDirectory(atPath: manager.temporaryDirectory.path)
                .filter { $0.hasPrefix("CFNetworkDownload_") && $0.hasSuffix(".tmp") })
        }
        let before = try temporaryDownloads()
        FixtureProtocol.script.withLock { $0 = [.init(code: 200, body: prefix, stall: true)] }
        let task = Task {
            try await CohereModelStore.transferPinnedFile(
                url: url, destination: destination, pinned: pinned, configuration: configuration,
                sleep: { _ in throw HarnessFailure(message: "unexpected retry") }, progress: { _ in }
            )
        }
        for _ in 0..<300 {
            if (try? Data(contentsOf: partial)) == Data(prefix.utf8) { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        let during = try temporaryDownloads()
        task.cancel()
        do {
            try await task.value
            throw HarnessFailure(message: "mid-stream cancellation succeeded")
        } catch CohereStoreError.cancelled {}
        try require((try? Data(contentsOf: partial)) == Data(prefix.utf8), "missing streamed prefix")
        try require(!manager.fileExists(atPath: destination.path), "partial became visible")
        try require(during.union(try temporaryDownloads()).isSubset(of: before), "orphan CFNetwork download")
        typealias Reply = FixtureProtocol.Reply
        let range = "bytes=\(prefix.utf8.count)-"
        let contentRange = "bytes \(prefix.utf8.count)-\(payload.count - 1)/\(payload.count)"
        let resume = Reply(code: 206, body: "def", headers: ["Content-Range": contentRange])
        let restart = Reply(code: 200, body: prefix + "def")
        // Resume the actual cancelled transfer. A second connection drops
        // before any further bytes arrive, so both requests need the same range.
        let cases: [([Reply], [String], [TimeInterval])] = [
            ([Reply(code: 200, body: "", drop: true), resume], [range, range], [1]),
            ([restart], [range], []),
            ([Reply(code: 416, body: ""), restart], [range, "-"], [1]),
            ([Reply(code: 429, body: "", headers: ["Retry-After": "9"]),
              Reply(code: 503, body: "", headers: ["Retry-After": "999"]), resume],
             Array(repeating: range, count: 3), [9, 30]),
        ]
        for (replies, ranges, delays) in cases {
            if !manager.fileExists(atPath: partial.path) { try Data(prefix.utf8).write(to: partial) }
            FixtureProtocol.script.withLock { $0 = replies }
            FixtureProtocol.ranges.withLock { $0 = [] }
            var slept: [TimeInterval] = []
            try await CohereModelStore.transferPinnedFile(
                url: url, destination: destination, pinned: pinned, configuration: configuration,
                sleep: { slept.append($0) }, progress: { _ in }
            )
            try require(FixtureProtocol.ranges.withLock { $0 } == ranges, "wrong retry ranges")
            try require(slept == delays, "wrong retry delay")
            try require(try Data(contentsOf: destination) == payload, "wrong resumed bytes")
            try require(!manager.fileExists(atPath: partial.path), "verified partial was not renamed")
            try manager.removeItem(at: destination)
        }
        try Data(prefix.utf8).write(to: partial)
        CohereModelStore.recoverTransactions(for: model, root: root)
        try require(!manager.fileExists(atPath: partial.path), "recovery left a partial")

        for body in ["short", prefix + "bad", prefix + "long"] {
            FixtureProtocol.script.withLock { $0 = [Reply(code: 200, body: body)] }
            do {
                try await CohereModelStore.transferPinnedFile(
                    url: url, destination: destination, pinned: pinned, configuration: configuration,
                    sleep: { _ in throw HarnessFailure(message: "unexpected checksum retry") }, progress: { _ in }
                )
                throw HarnessFailure(message: "corrupt download accepted")
            } catch CohereStoreError.checksumMismatch {}
            try require(!manager.fileExists(atPath: partial.path), "corrupt partial survived")
            try require(!manager.fileExists(atPath: destination.path), "corrupt file published")
        }
    }
}
