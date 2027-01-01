import Foundation
import FluidAudio

/// Whether the currently loaded Cohere install is the declared legacy generation.
/// Legacy Nano stays dictation-capable but must decline live preview.
@MainActor var cohereLoadedIsLegacy = false

enum CohereDecodePolicy {
    static func mode(for command: [String: Any]) -> CohereAsrConfig.TranscriptMode {
        command["clean_mode"] as? Bool == true ? .clean : .verbatim
    }

    static func concurrency(
        samples: Int, physicalMemory: UInt64 = ProcessInfo.processInfo.physicalMemory
    ) -> Int {
        let window = Int(CohereAsrConfig.maxAudioSeconds) * CohereAsrConfig.sampleRate
        return samples > window && physicalMemory >= 16 * 1024 * 1024 * 1024 ? 2 : 1
    }
}

extension ParakeetSidecar {
    /// Downloads (when asked) and loads a Cohere model. Ordinary loads are
    /// strictly non-destructive: a checksum or generation mismatch is reported
    /// for repair, never deleted. Updates are verified in staging and
    /// loaded once at the final path before the swap is committed.
    static func loadCohere(_ model: CohereLocalModel, forceDownload: Bool, encoder: JSONEncoder) async -> Bool {
        let pin = model.pin
        do {
            let loaded: CoherePipeline.LoadedModels
            var loadedIsLegacy = false
            if forceDownload {
                loaded = try await CohereModelStore.install(
                    pin: pin,
                    legacy: model.legacyPin,
                    download: { staging, fileProgress in
                        try await withLibraryStdoutRedirected {
                            try await CohereModelStore.downloadPinnedFiles(pin, into: staging, progress: fileProgress)
                        }
                    },
                    load: { active in
                        try await withLibraryStdoutRedirected {
                            try await CoherePipeline.loadModels(
                                encoderDir: active,
                                decoderDir: active,
                                vocabDir: active,
                                model: model.fluidModel,
                                decoderVariant: pin.decoderVariant,
                                encoderComputeUnits: pin.encoderComputeUnits,
                                decoderComputeUnits: pin.decoderComputeUnits,
                                wordTimestamps: false
                            )
                        }
                    },
                    willLoad: {
                        sendResponse(ProgressResponse(progress: 0.9, phase: "preparing"), encoder: encoder)
                    },
                    progress: { fraction in
                        sendResponse(
                            ProgressResponse(progress: max(0.0, min(0.9, fraction * 0.9)), phase: "downloading"),
                            encoder: encoder
                        )
                    }
                )
            } else {
                guard let installed = CohereModelStore.installedPin(current: pin, legacy: model.legacyPin) else {
                    let hasFiles = FileManager.default.fileExists(atPath: pin.directory.path)
                    if hasFiles {
                        let ambiguous = CohereModelStore.unexpectedTopLevelEntry(in: pin.directory, pin: pin) != nil
                        log("❌ \(model.displayName) files do not match their pinned generation; leaving them untouched")
                        sendError(
                            ambiguous ? "model_ambiguous_files" : "model_checksum_mismatch",
                            message: ambiguous
                                ? "\(model.displayName) contains files outside its verified generation. The existing files were left untouched; download it again to repair the installation."
                                : "\(model.displayName) does not match its expected files. The existing files were left untouched; download it again to repair the installation.",
                            encoder: encoder
                        )
                    } else {
                        sendError(
                            "model_not_downloaded",
                            message: "\(model.displayName) is not downloaded. Download it before selecting it.",
                            encoder: encoder
                        )
                    }
                    return false
                }
                loadedIsLegacy = installed.isLegacy
                loaded = try await withLibraryStdoutRedirected {
                    try await CoherePipeline.loadModels(
                        encoderDir: installed.directory,
                        decoderDir: installed.directory,
                        vocabDir: installed.directory,
                        model: model.fluidModel,
                        decoderVariant: installed.pin.decoderVariant,
                        encoderComputeUnits: installed.pin.encoderComputeUnits,
                        decoderComputeUnits: installed.pin.decoderComputeUnits,
                        wordTimestamps: false
                    )
                }
            }
            coherePipeline = CoherePipeline()
            cohereModels = loaded
            cohereLoadedIsLegacy = loadedIsLegacy
            isModelLoaded = true
            return true
        } catch let storeError as CohereStoreError {
            let message: String
            let code: String
            switch storeError {
            case .checksumMismatch:
                code = "model_checksum_mismatch"
                message = "The downloaded model files did not match their expected checksums. Any existing installation was left untouched; try the download again."
            case .ambiguousFiles:
                code = "model_ambiguous_files"
                message = "The model folder contains files outside the verified generation. Any existing installation was left untouched; download it again to repair the installation."
            case .insufficientDiskSpace:
                code = "model_download_failed"
                message = "There is not enough free disk space to download \(model.displayName). Any existing installation was left untouched."
            case .writeFailed:
                code = "model_download_failed"
                message = "The model files could not be written to disk. Any existing installation was left untouched; check free space and try again."
            case .cancelled:
                code = "model_download_cancelled"
                message = "The model download was cancelled. Any existing installation was left untouched."
            case .installFailed:
                code = "model_install_failed"
                message = "The verified model could not be installed. Any existing installation was left untouched; try the download again."
            case .network:
                code = "model_download_failed"
                message = "The model download failed. Any existing installation was left untouched; check the connection and try again."
            }
            log("❌ Cohere install failed: \(String(describing: storeError))")
            sendError(code, message: message, encoder: encoder)
            return false
        } catch {
            log("❌ Cohere load failed after verification; existing files were left untouched")
            sendError(
                "model_load_error",
                message: "Failed to load \(model.displayName). The existing files were left untouched; download it again if the problem persists.",
                encoder: encoder
            )
            return false
        }
    }

}
