// C ABI over Apple's public Core ML API for one static encoder bucket.
// Build: swiftc -O -emit-library -module-name VTCoreMLShim CoreMLShim.swift -o libvtcoreml.dylib
// Nothing here logs; failures are negative return codes.

import Accelerate
import CoreML
import CoreVideo
import Foundation

private final class Encoder {
    let model: MLModel
    let melFrames: Int
    let encoderFrames: Int
    let mel: MLMultiArray
    let lengths: MLMultiArray
    let output: MLMultiArray
    let inputs: MLDictionaryFeatureProvider
    let options = MLPredictionOptions()

    init(model: MLModel, melFrames: Int, encoderFrames: Int) throws {
        self.model = model
        self.melFrames = melFrames
        self.encoderFrames = encoderFrames
        mel = try surfaceArray(rows: melFrames, columns: 128)
        output = try surfaceArray(rows: encoderFrames, columns: 1024)
        lengths = try MLMultiArray(shape: [4], dataType: .float16)
        inputs = try MLDictionaryFeatureProvider(dictionary: [
            "mel": MLFeatureValue(multiArray: mel),
            "stage_lengths": MLFeatureValue(multiArray: lengths),
        ])
        options.outputBackings = ["encoder": output]
    }
}

// IOSurface-backed float16 [1, rows, columns] so the Neural Engine reads and
// writes it without a copy.
private func surfaceArray(rows: Int, columns: Int) throws -> MLMultiArray {
    var buffer: CVPixelBuffer?
    let attributes: [String: Any] = [kCVPixelBufferIOSurfacePropertiesKey as String: [:] as [String: Any]]
    let status = CVPixelBufferCreate(
        kCFAllocatorDefault, columns, rows, kCVPixelFormatType_OneComponent16Half,
        attributes as CFDictionary, &buffer)
    guard status == kCVReturnSuccess, let buffer else { throw CocoaError(.featureUnsupported) }
    return MLMultiArray(pixelBuffer: buffer, shape: [1, NSNumber(value: rows), NSNumber(value: columns)])
}

private func units(_ code: Int32) -> MLComputeUnits? {
    switch code {
    case 0: return .cpuAndNeuralEngine
    case 1: return .cpuOnly
    case 2: return .cpuAndGPU
    case 3: return .all
    default: return nil
    }
}

private func configuration(_ function: UnsafePointer<CChar>, _ unitsCode: Int32) -> MLModelConfiguration? {
    guard let computeUnits = units(unitsCode) else { return nil }
    let config = MLModelConfiguration()
    config.computeUnits = computeUnits
    config.functionName = String(cString: function)
    return config
}

private func nowNs() -> UInt64 { DispatchTime.now().uptimeNanoseconds }

/// Compiles an .mlpackage into a fresh .mlmodelc moved to `dest` (must not exist).
@_cdecl("vt_coreml_compile")
public func vt_coreml_compile(
    _ package: UnsafePointer<CChar>, _ dest: UnsafePointer<CChar>, _ elapsedNs: UnsafeMutablePointer<UInt64>
) -> Int32 {
    let start = nowNs()
    guard let compiled = try? MLModel.compileModel(at: URL(fileURLWithPath: String(cString: package))) else {
        return -1
    }
    elapsedNs.pointee = nowNs() - start
    do {
        try FileManager.default.moveItem(at: compiled, to: URL(fileURLWithPath: String(cString: dest)))
    } catch {
        try? FileManager.default.removeItem(at: compiled)
        return -2
    }
    return 0
}

/// Loads one bucket function of a compiled model; returns nil on failure.
@_cdecl("vt_coreml_load")
public func vt_coreml_load(
    _ compiled: UnsafePointer<CChar>, _ function: UnsafePointer<CChar>, _ unitsCode: Int32,
    _ melFrames: Int32, _ encoderFrames: Int32, _ elapsedNs: UnsafeMutablePointer<UInt64>
) -> UnsafeMutableRawPointer? {
    guard let config = configuration(function, unitsCode), melFrames > 0, encoderFrames > 0 else { return nil }
    let start = nowNs()
    guard let model = try? MLModel(contentsOf: URL(fileURLWithPath: String(cString: compiled)), configuration: config),
          let encoder = try? Encoder(model: model, melFrames: Int(melFrames), encoderFrames: Int(encoderFrames))
    else { return nil }
    elapsedNs.pointee = nowNs() - start
    return Unmanaged.passRetained(encoder).toOpaque()
}

/// Encodes one padded frame-major f32 mel [melFrames, 128] with stage lengths
/// [L0, L1, L2, L3]; writes the first `outFrames` encoder rows as f32 [outFrames, 1024].
@_cdecl("vt_coreml_encode")
public func vt_coreml_encode(
    _ handle: UnsafeMutableRawPointer, _ mel: UnsafePointer<Float>, _ melCount: Int,
    _ stageLengths: UnsafePointer<Float>, _ out: UnsafeMutablePointer<Float>, _ outFrames: Int,
    _ predictNs: UnsafeMutablePointer<UInt64>
) -> Int32 {
    let encoder = Unmanaged<Encoder>.fromOpaque(handle).takeUnretainedValue()
    guard melCount == encoder.melFrames * 128, outFrames > 0, outFrames <= encoder.encoderFrames else { return -1 }
    var converted = true
    encoder.mel.withUnsafeMutableBytes { raw, strides in
        var src = vImage_Buffer(
            data: UnsafeMutableRawPointer(mutating: mel), height: vImagePixelCount(encoder.melFrames),
            width: 128, rowBytes: 128 * 4)
        var dst = vImage_Buffer(
            data: raw.baseAddress, height: vImagePixelCount(encoder.melFrames), width: 128,
            rowBytes: strides[1] * 2)
        converted = vImageConvert_PlanarFtoPlanar16F(&src, &dst, 0) == kvImageNoError
    }
    guard converted else { return -2 }
    encoder.lengths.withUnsafeMutableBufferPointer(ofType: Float16.self) { values, _ in
        for k in 0..<4 { values[k] = Float16(stageLengths[k]) }
    }
    let start = nowNs()
    guard (try? encoder.model.prediction(from: encoder.inputs, options: encoder.options)) != nil else { return -3 }
    predictNs.pointee = nowNs() - start
    encoder.output.withUnsafeBytes { raw, strides in
        var src = vImage_Buffer(
            data: UnsafeMutableRawPointer(mutating: raw.baseAddress), height: vImagePixelCount(outFrames),
            width: 1024, rowBytes: strides[1] * 2)
        var dst = vImage_Buffer(data: out, height: vImagePixelCount(outFrames), width: 1024, rowBytes: 1024 * 4)
        converted = vImageConvert_Planar16FtoPlanarF(&src, &dst, 0) == kvImageNoError
    }
    return converted ? 0 : -4
}

@_cdecl("vt_coreml_free")
public func vt_coreml_free(_ handle: UnsafeMutableRawPointer) {
    Unmanaged<Encoder>.fromOpaque(handle).release()
}

/// MLComputePlan audit of one function: JSON counts of MIL operations by
/// operator and preferred device, plus estimated-cost shares. Writes at most
/// `capacity` bytes including the terminating NUL; returns the JSON length.
@_cdecl("vt_coreml_plan")
public func vt_coreml_plan(
    _ compiled: UnsafePointer<CChar>, _ function: UnsafePointer<CChar>, _ unitsCode: Int32,
    _ json: UnsafeMutablePointer<CChar>, _ capacity: Int
) -> Int32 {
    guard #available(macOS 14.4, *), let config = configuration(function, unitsCode) else { return -1 }
    let url = URL(fileURLWithPath: String(cString: compiled))
    let name = String(cString: function)
    let semaphore = DispatchSemaphore(value: 0)
    final class Box: @unchecked Sendable { var plan: MLComputePlan? }
    let box = Box()
    Task.detached {
        box.plan = try? await MLComputePlan.load(contentsOf: url, configuration: config)
        semaphore.signal()
    }
    semaphore.wait()
    guard let plan = box.plan, case let .program(program) = plan.modelStructure,
          let main = program.functions[name]
    else { return -2 }
    var counts: [String: [String: Int]] = [:]
    var cost: [String: Double] = [:]
    var unknownCost = 0
    func device(_ d: MLComputeDevice?) -> String {
        switch d {
        case .some(.neuralEngine): return "ane"
        case .some(.gpu): return "gpu"
        case .some(.cpu): return "cpu"
        default: return "none"
        }
    }
    func visit(_ block: MLModelStructure.Program.Block) {
        for op in block.operations {
            let usage = plan.deviceUsage(for: op)
            let where_ = device(usage?.preferred)
            counts[op.operatorName, default: [:]][where_, default: 0] += 1
            if let weight = plan.estimatedCost(of: op)?.weight {
                cost[where_, default: 0] += weight
            } else {
                unknownCost += 1
            }
            for inner in op.blocks { visit(inner) }
        }
    }
    visit(main.block)
    let object: [String: Any] = ["ops": counts, "estimated_cost": cost, "ops_without_cost": unknownCost]
    guard let data = try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]),
          data.count < capacity
    else { return -3 }
    data.withUnsafeBytes { bytes in
        bytes.copyBytes(to: UnsafeMutableRawBufferPointer(start: json, count: data.count))
    }
    json[data.count] = 0
    return Int32(data.count)
}
