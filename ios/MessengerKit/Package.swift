// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "MessengerKit",
    platforms: [.iOS(.v17)],
    products: [.library(name: "MessengerKit", targets: ["MessengerKit"])],
    targets: [
        // Both made by scripts/build-ios.sh from the Rust `ffi` crate.
        .binaryTarget(name: "messenger_ffiFFI", path: "messenger_ffiFFI.xcframework"),
        .target(
            name: "MessengerFFI",
            dependencies: ["messenger_ffiFFI"],
            linkerSettings: [.linkedFramework("Security")]  // SQLCipher uses CommonCrypto
        ),
        // Shared by the app and its notification extension.
        .target(name: "MessengerKit", dependencies: ["MessengerFFI"]),
    ]
)
