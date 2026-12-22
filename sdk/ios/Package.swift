// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "PosmosSDK",
    platforms: [
        .iOS(.v16)
    ],
    products: [
        .library(name: "PosmosSDK", targets: ["PosmosSDK"])
    ],
    targets: [
        .target(
            name: "PosmosCoreFFI",
            path: "Sources/PosmosCoreFFI",
            publicHeadersPath: "include"
        ),
        .target(
            name: "PosmosSDK",
            dependencies: ["PosmosCoreFFI"],
            path: "Sources/PosmosSDK",
            linkerSettings: [
                .linkedFramework("AVFoundation"),
                .linkedFramework("Vision"),
                .linkedFramework("UIKit"),
                .linkedFramework("SwiftUI")
            ]
        ),
        .testTarget(
            name: "PosmosSDKTests",
            dependencies: ["PosmosSDK"],
            path: "Tests/PosmosSDKTests"
        )
    ]
)
