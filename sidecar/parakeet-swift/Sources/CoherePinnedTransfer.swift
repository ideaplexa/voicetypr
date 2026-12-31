import Darwin
import FluidAudio
import Foundation
import os

extension CohereModelStore {
    static func transferPinnedFile(
        url: URL, destination: URL, pinned: CoherePinnedFile,
        configuration: URLSessionConfiguration = ModelHub.session.configuration,
        sleep: (TimeInterval) async throws -> Void = { try await Task.sleep(for: .seconds($0)) },
        progress: @escaping @Sendable (UInt64) -> Void
    ) async throws {
        let partial = destination.appendingPathExtension("partial")
        let manager = FileManager.default
        for attempt in 1...4 {
            try Task.checkCancellation()
            do {
                try manager.createDirectory(at: destination.deletingLastPathComponent(), withIntermediateDirectories: true)
                let fd = open(partial.path, O_WRONLY | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0o600)
                guard fd >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
                let handle = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
                do {
                    let offset = try handle.seekToEnd()
                    if offset < pinned.size {
                        let transfer = PinnedTransfer(handle: handle, offset: offset, size: pinned.size, progress: progress)
                        try await transfer.download(url, configuration: configuration)
                    }
                    try handle.close()
                } catch {
                    try? handle.close()
                    throw error
                }
                try Task.checkCancellation()
                guard fileMatches(partial, pinned: pinned) else { throw CohereStoreError.checksumMismatch }
                try manager.moveItem(at: partial, to: destination)
                progress(pinned.size)
                return
            } catch let error as CohereStoreError {
                if error == .checksumMismatch { try? manager.removeItem(at: partial) }
                throw error
            } catch {
                if Task.isCancelled || error is CancellationError || (error as? URLError)?.code == .cancelled {
                    throw CohereStoreError.cancelled
                }
                if isOutOfSpace(error) { throw CohereStoreError.insufficientDiskSpace }
                let hint = error as? RetryHint
                guard error is URLError || hint != nil else { throw CohereStoreError.writeFailed }
                guard attempt < 4 else { throw CohereStoreError.network }
                progress(0)
                try await sleep(max(Double(1 << (attempt - 1)), hint?.seconds ?? 0))
            }
        }
    }

    private struct RetryHint: Error {
        let seconds: TimeInterval

        init(_ response: HTTPURLResponse) {
            guard let value = response.value(forHTTPHeaderField: "Retry-After") else {
                seconds = 0
                return
            }
            if let delay = TimeInterval(value), delay.isFinite {
                seconds = min(30, max(0, delay))
            } else {
                let formatter = DateFormatter()
                formatter.locale = Locale(identifier: "en_US_POSIX")
                formatter.timeZone = TimeZone(secondsFromGMT: 0)
                formatter.dateFormat = "EEE, dd MMM yyyy HH:mm:ss zzz"
                seconds = min(30, max(0, formatter.date(from: value)?.timeIntervalSinceNow ?? 0))
            }
        }
    }

    // URLSession's default serial delegate queue owns all writes and response
    // state after resume. Only continuation registration races cancellation.
    private final class PinnedTransfer: NSObject, URLSessionDataDelegate, @unchecked Sendable {
        private let handle: FileHandle
        private let size: UInt64
        private let progress: @Sendable (UInt64) -> Void
        private var written: UInt64
        private var failure: Error?
        private let pending = OSAllocatedUnfairLock<CheckedContinuation<Void, Error>?>(initialState: nil)

        init(handle: FileHandle, offset: UInt64, size: UInt64, progress: @escaping @Sendable (UInt64) -> Void) {
            self.handle = handle
            self.written = offset
            self.size = size
            self.progress = progress
        }

        func download(_ url: URL, configuration: URLSessionConfiguration) async throws {
            configuration.urlCache = nil
            let session = URLSession(configuration: configuration, delegate: self, delegateQueue: nil)
            defer { session.finishTasksAndInvalidate() }
            var request = URLRequest(url: url)
            request.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
            if written > 0 { request.setValue("bytes=\(written)-", forHTTPHeaderField: "Range") }
            let task = session.dataTask(with: request)
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { continuation in
                    pending.withLock { $0 = continuation }
                    task.resume()
                    if Task.isCancelled { task.cancel() }
                }
            } onCancel: {
                if self.pending.withLock({ $0 != nil }) { task.cancel() }
            }
        }

        func urlSession(
            _ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
            completionHandler: @escaping @Sendable (URLSession.ResponseDisposition) -> Void
        ) {
            do {
                guard let http = response as? HTTPURLResponse else { throw CohereStoreError.network }
                switch http.statusCode {
                case 200, 416:
                    try handle.truncate(atOffset: 0)
                    written = 0
                    if http.statusCode == 416 { throw URLError(.badServerResponse) }
                case 206:
                    guard written > 0,
                          http.value(forHTTPHeaderField: "Content-Range") == "bytes \(written)-\(size - 1)/\(size)"
                    else { throw CohereStoreError.network }
                case 429, 503: throw RetryHint(http)
                case 500..<600: throw URLError(.badServerResponse)
                default: throw CohereStoreError.network
                }
                completionHandler(.allow)
            } catch {
                failure = error
                completionHandler(.cancel)
            }
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
            guard failure == nil else { return }
            do {
                guard UInt64(data.count) <= size - written else { throw CohereStoreError.checksumMismatch }
                try handle.write(contentsOf: data)
                written += UInt64(data.count)
                progress(written)
            } catch {
                failure = error
                dataTask.cancel()
            }
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            // Do not close or retry while any queued writes can still run.
            let continuation = pending.withLock { current in
                defer { current = nil }
                return current
            }
            if let error = failure ?? error {
                continuation?.resume(throwing: error)
            } else {
                continuation?.resume()
            }
        }
    }
}
