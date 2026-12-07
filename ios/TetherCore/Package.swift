// swift-tools-version:5.7
// Pure-Swift protocol code shared by the iPad app. No UIKit, so CI can run
// its tests with `swift test` on the macOS runner.
import PackageDescription

let package = Package(
    name: "TetherCore",
    platforms: [.iOS(.v15), .macOS(.v12)],
    products: [.library(name: "TetherCore", targets: ["TetherCore"])],
    targets: [
        .target(name: "TetherCore"),
        .testTarget(name: "TetherCoreTests", dependencies: ["TetherCore"]),
    ]
)
