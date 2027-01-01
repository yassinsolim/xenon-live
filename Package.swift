// swift-tools-version:5.9
// The client for iOS and macOS: see docs/INTEGRATION.md. It is here and not in sdk/swift because SwiftPM only finds
// the package of a repository at its root, and a package has no files from above its own folder.
import PackageDescription

let package = Package(
    name: "xenon-live",
    platforms: [.iOS(.v15), .macOS(.v12)],
    products: [.library(name: "XenonLive", targets: ["XenonLive"])],
    targets: [
        .target(name: "CXenonLive", path: "sdk", sources: ["src/xenon_live.c"], publicHeadersPath: "include"),
        .target(name: "XenonLive", dependencies: ["CXenonLive"], path: "sdk/swift/Sources/XenonLive"),
        .testTarget(name: "XenonLiveTests", dependencies: ["XenonLive"], path: "sdk/swift/Tests/XenonLiveTests"),
    ]
)
