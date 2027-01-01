// swift-tools-version: 6.0
// The swift-tools-version declares the minimum version of Swift required to build this package.

import PackageDescription

let package = Package(
    name: "ParakeetSidecar",
    platforms: [
        .macOS(.v14)  // FluidAudio 0.14+ diarization/offline APIs require macOS 14+
    ],
    dependencies: [
        .package(url: "https://github.com/FluidInference/FluidAudio.git", exact: "0.18.8")
    ],
    targets: [
        .executableTarget(
            name: "ParakeetSidecar",
            dependencies: [
                .product(name: "FluidAudio", package: "FluidAudio")
            ],
            exclude: ["FluidAudioOverlay"],
            // main.swift holds the @main type. SwiftPM only parses it as a
            // library file on its own when the target has a single source file.
            swiftSettings: [.unsafeFlags(["-parse-as-library"])]
        ),
    ]
)
