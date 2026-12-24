// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "EHWebMac",
    platforms: [
        .macOS(.v13)
    ],
    products: [
        .executable(name: "EHWebAgent", targets: ["EHWebAgent"]),
        .library(
            name: "EHWebCore",
            targets: ["EHWebCore"]
        ),
        .executable(
            name: "EH-Web-Darwin-arm",
            targets: ["EHWebMac"]
        )
    ],
    targets: [
        .target(
            name: "CEhWebBridge",
            path: "Sources/CEhWebBridge",
            publicHeadersPath: "include"
        ),
        .target(
            name: "EHWebCore",
            dependencies: ["CEhWebBridge"],
            path: "Sources/EHWebCore",
            linkerSettings: [
                .unsafeFlags([
                    "-Lbridge/target/aarch64-apple-darwin/release",
                    "-leh_web_bridge"
                ]),
                .linkedFramework("Security"),
                .linkedFramework("CoreFoundation"),
                .linkedFramework("SystemConfiguration"),
                .linkedLibrary("resolv")
            ]
        ),
        .executableTarget(name: "EHWebAgent", dependencies: ["EHWebCore"]),
        .executableTarget(
            name: "EHWebMac",
            dependencies: ["EHWebCore"],
            path: "Sources/EHWebMac",
            linkerSettings: [
                .linkedFramework("AppKit"),
                .linkedFramework("WebKit"),
                .linkedFramework("Network")
            ]
        )
    ]
)
