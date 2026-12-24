#!/usr/bin/env swift
import AppKit
import CoreGraphics
import Foundation

guard CommandLine.arguments.count >= 3 else {
    fputs("Usage: make-app-icon.swift <input.png> <output.png>\n", stderr)
    exit(1)
}

let inputPath = CommandLine.arguments[1]
let outputPath = CommandLine.arguments[2]

guard let srcImage = NSImage(contentsOfFile: inputPath),
      let cgSrc = srcImage.cgImage(forProposedRect: nil, context: nil, hints: nil)
else {
    fputs("Failed to load input image: \(inputPath)\n", stderr)
    exit(1)
}

let canvasSize = 1024
let inset: CGFloat = 100.0 // Apple macOS HIG: 824x824 icon body centered in 1024x1024 canvas
let bodySize = CGFloat(canvasSize) - inset * 2.0
let cornerRadius = bodySize * 0.2237 // Apple continuous squircle proportion (~184.3px on 824px)

guard let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: canvasSize,
    pixelsHigh: canvasSize,
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .deviceRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
) else {
    fputs("Failed to create bitmap\n", stderr)
    exit(1)
}
rep.size = NSSize(width: canvasSize, height: canvasSize)

NSGraphicsContext.saveGraphicsState()
guard let nsCtx = NSGraphicsContext(bitmapImageRep: rep) else {
    fputs("Failed to create graphics context\n", stderr)
    exit(1)
}
NSGraphicsContext.current = nsCtx
let ctx = nsCtx.cgContext
ctx.setShouldAntialias(true)
ctx.setAllowsAntialiasing(true)
ctx.interpolationQuality = .high

// Clear to fully transparent
ctx.clear(CGRect(x: 0, y: 0, width: canvasSize, height: canvasSize))

// Continuous squircle clip path (824x824 centered at 100,100)
let bodyRect = CGRect(x: inset, y: inset, width: bodySize, height: bodySize)
let squircle = CGPath(roundedRect: bodyRect, cornerWidth: cornerRadius, cornerHeight: cornerRadius, transform: nil)

ctx.saveGState()
ctx.addPath(squircle)
ctx.clip()

// Slightly overscale source by 2% so any tiny transparent corners on the source PNG are fully filled
let bleed: CGFloat = bodySize * 0.02
let drawRect = bodyRect.insetBy(dx: -bleed, dy: -bleed)
ctx.draw(cgSrc, in: drawRect)
ctx.restoreGState()

NSGraphicsContext.restoreGraphicsState()

guard let pngData = rep.representation(using: .png, properties: [:]) else {
    fputs("Failed to encode PNG\n", stderr)
    exit(1)
}
try pngData.write(to: URL(fileURLWithPath: outputPath))
print(outputPath)
